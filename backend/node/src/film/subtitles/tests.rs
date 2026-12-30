use super::*;
use hegel::{TestCase, generators as gs};

mod dvd;

#[test]
fn only_film_gets_other_names_after_its_matches() {
    let names = [
        "A/Movie.mkv",
        "A/English.srt",
        "A/subs/MOVIE.fr.VTT",
        "A/Sub/2_English.ssa",
        "A/Subtitles/Movie/eng.forced.ass",
        "A/Movie.en.SRT",
        "B/Movie.mkv",
        "A/Subtitles/Movie 2/eng.ass",
        "A/film.txt",
        "A/Movie 2.mp4",
    ];
    let offered = |n| {
        beside(names[0], Place::Folder, &names[..n])
            .into_iter()
            .map(|c| (c.file, c.label))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        offered(9),
        [
            (5, "en"),
            (2, "fr"),
            (1, "English"),
            (3, "2_English"),
            (4, "eng.forced")
        ]
    );
    assert_eq!(offered(10), [(5, "en"), (2, "fr"), (4, "eng.forced")]);
}

#[test]
fn chat_uses_the_newest_name_and_never_scans_folders() {
    let names = [
        "E1.srt",
        "E1.mkv",
        "E10.srt",
        "E1.srt",
        "English.srt",
        "E1.srt.exe",
        "Subs/E1.srt",
        "E1_English.sdh.ass",
    ];
    let choices = beside(names[1], Place::Chat, &names);
    assert_eq!(
        choices,
        [
            Choice {
                file: 0,
                format: Format::Srt,
                label: ""
            },
            Choice {
                file: 7,
                format: Format::Ass,
                label: "English.sdh"
            },
        ]
    );
}

#[hegel::test(test_cases = 100)]
fn only_the_longest_film_name_gets_the_file(tc: TestCase) {
    let count = tc.draw(gs::integers::<usize>().min_value(2).max_value(10));
    let mut name = String::from("Movie");
    let mut paths = Vec::new();
    for n in 1..=count {
        paths.push(format!("{name}.mkv"));
        name.push(SEPARATORS[tc.draw(gs::integers::<usize>().max_value(3))]);
        name.push_str(&n.to_string());
    }
    let winner = paths.last().unwrap().clone();
    let stem = winner.strip_suffix(".mkv").unwrap();
    paths.push(format!("{stem}.avi"));
    paths.push(format!("{stem}.en.srt"));
    if tc.draw(gs::booleans()) {
        paths.reverse();
    }
    let names = paths.iter().map(String::as_str).collect::<Vec<_>>();
    for film in &names {
        if film.ends_with(".srt") {
            continue;
        }
        for place in [Place::Chat, Place::Folder] {
            let got = beside(film, place, &names);
            assert_eq!(
                got.len(),
                usize::from(film.starts_with(stem)),
                "{film} {names:?}"
            );
            for choice in got {
                assert_eq!(choice.label, "en");
            }
        }
    }
}

#[test]
fn pairs_stay_together_and_the_menu_is_bounded() {
    let names = [
        "A/X.fr.idx",
        "A/x.FR.SUB",
        "A/X.en.sub",
        "A/X.en.idx",
        "A/X.en.SUB",
        "A/X.ko.idx",
        "A/Sub/X.ko.sub",
        "A/X.srt",
    ];
    let offered = beside("A/X.mkv", Place::Folder, &names);
    assert_eq!(offered.len(), 2);
    assert_eq!(
        offered[0],
        Choice {
            file: 0,
            format: Format::VobSub { sub: 1 },
            label: "fr"
        }
    );
    let files: Vec<_> = (0..80).rev().map(|n| format!("X.{n}.srt")).collect();
    let labels = files.iter().map(String::as_str).collect::<Vec<_>>();
    let got = beside("X.mkv", Place::Folder, &labels);
    assert_eq!(got.len(), 50);
    assert_eq!(got[49].label, "49");
}

#[test]
fn cues_keep_overlaps_and_skip_bad_blocks() {
    let srt = "1\r\n00:00:02,000 --> 00:00:04,500\r\n<i>A & B</i>\r\nSecond\r\n\r\n\
               2\r\n00:00:10,000 --> 00:00:09,000\r\nbroken\r\n\r\n\
               00:00:01.000 --> 00:00:03.000\r\nEarlier\r\n\r\n\
               00:00:02.000 --> 00:00:03.000\r\nAlso";
    let Text::Lines(lines) = read_text(Format::Srt, srt.as_bytes()).unwrap() else {
        panic!()
    };
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].bytes, b"Earlier");
    assert_eq!(lines[1].start_ns, 2_000_000_000);
    assert_eq!(lines[1].duration_ns, Some(2_500_000_000));
    assert_eq!(lines[1].bytes, b"<i>A & B</i>\nSecond");
    assert_eq!(lines[2].bytes, b"Also");
    let vtt = b"WEBVTT\n\nNOTE\n00:00.000 --> 00:02.000\nHidden\n\nid\n00:01.000 --> 00:03.000 align:start\nEarlier";
    let cr = vtt.map(|byte| if byte == b'\n' { b'\r' } else { byte });
    assert_eq!(
        read_text(Format::WebVtt, &cr),
        read_text(Format::WebVtt, vtt)
    );
    assert_eq!(
        read_text(Format::WebVtt, vtt),
        Ok(Text::Lines(vec![lines.into_iter().next().unwrap()]))
    );
}

#[hegel::test(test_cases = 100)]
fn marked_and_unmarked_text_agree(tc: TestCase) {
    let start = tc.draw(gs::integers::<u32>().max_value(58));
    let duration = tc.draw(gs::integers::<u32>().min_value(1).max_value(999));
    let content =
        "Zoë こんにちは 🌙".repeat(tc.draw(gs::integers::<usize>().min_value(1).max_value(300)));
    let text = format!("00:00:{start:02},000 --> 00:00:{start:02},{duration:03}\n{content}");
    let expected = Text::Lines(vec![crate::film::matroska::Line {
        start_ns: u64::from(start) * 1_000_000_000,
        duration_ns: Some(u64::from(duration) * 1_000_000),
        bytes: content.into_bytes(),
    }]);
    let marked = format!("\u{feff}{text}");
    for bytes in [
        text.into_bytes(),
        marked.as_bytes().to_vec(),
        marked.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        marked.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    ] {
        assert_eq!(read_text(Format::Srt, &bytes).unwrap(), expected);
    }
}

#[test]
fn legacy_text_and_authored_styles() {
    let lines = b"00:01.000 --> 00:02.000\nCaf\xe9, d\xe9j\xe0 vu. O\xf9 est l'\xe9t\xe9 ?";
    let Text::Lines(got) = read_text(Format::Srt, lines).unwrap() else {
        panic!()
    };
    assert_eq!(got[0].bytes, "Café, déjà vu. Où est l'été ?".as_bytes());
    let script = "[Script Info]\r\n[Events]\r\nDialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\\i1}Hello\r\n";
    for format in [Format::Ass, Format::Ssa] {
        assert_eq!(
            read_text(format, script.as_bytes()),
            Ok(Text::Script(script.into()))
        );
    }
}

#[test]
fn damaged_characters_leave_other_letters_intact() {
    let cue = b"00:01.000 --> 00:02.000\n";
    let check = |file: &[u8], expected: &str| {
        let Text::Lines(got) = read_text(Format::Srt, file).unwrap() else {
            panic!()
        };
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bytes, expected.as_bytes());
    };
    let words = "Café, déjà vu. 今日も晴れ。".repeat(400);
    for mark in [b"".as_slice(), b"\xef\xbb\xbf"] {
        let bytes = [mark, cue, words.as_bytes(), b"\xff", words.as_bytes()].concat();
        check(&bytes, &format!("{words}�{words}"));
    }
    for (encoding, phrase) in [
        (
            encoding_rs::SHIFT_JIS,
            "こんにちは。今日はとてもいい天気ですね。",
        ),
        (encoding_rs::GBK, "今天是星期天，我们一起去公园散步。"),
    ] {
        let words = phrase.repeat(20);
        let mut bytes = vec![0; words.len() + 32];
        let (status, _, n, errors) = encoding
            .new_encoder()
            .encode_from_utf8(&words, &mut bytes, true);
        assert_eq!(status, encoding_rs::CoderResult::InputEmpty);
        assert!(!errors);
        let encoded = &bytes[..n];
        check(&[cue.as_slice(), encoded].concat(), &words);
        if encoding == encoding_rs::SHIFT_JIS {
            // Unassigned two-byte code between two intact sentences.
            check(
                &[cue.as_slice(), encoded, b"\x81\xad", encoded].concat(),
                &format!("{words}�{words}"),
            );
        }
    }
}

#[hegel::test(test_cases = 100)]
fn srt_times_separate_cues_even_when_blank_lines_do_not(tc: TestCase) {
    let mut text = String::new();
    let mut expected = Vec::new();
    for n in 1..=tc.draw(gs::integers::<u64>().min_value(2).max_value(15)) {
        if tc.draw(gs::booleans()) {
            text.push('\n');
        }
        if tc.draw(gs::booleans()) {
            text.push_str(&format!("{n}\n"));
            if tc.draw(gs::booleans()) {
                text.push('\n');
            }
        }
        let code = tc.draw(gs::integers::<u32>());
        let line = format!("Hello\n\n{code}\nthere {n}");
        text.push_str(&format!("00:{n:02}.000 --> 00:{:02}.000\n{line}\n", n + 1));
        expected.push(crate::film::matroska::Line {
            start_ns: n * 1_000_000_000,
            duration_ns: Some(1_000_000_000),
            bytes: line.into_bytes(),
        });
    }
    assert_eq!(
        read_text(Format::Srt, text.as_bytes()),
        Ok(Text::Lines(expected))
    );
}

#[test]
fn attachments_and_event_comments_do_not_take_header_space() {
    let info = "[Script Info]\r\nTitle: Example\n";
    let events = "[Events]\r\nFormat: Start, End, Text\r";
    let cue = "Dialogue: 0:00:01.00,0:00:03.00,Hello\r\n";
    let font = format!(
        " [fONts] \nfontname: unused\n[Events]suffix\n[{}...\r\n",
        "!".repeat(3_000_000)
    );
    let graphics = "[Graphics]\r\nfilename: unused\n[encoded data\n";
    let comment = format!("Comment: {}\n", "a".repeat(1_100_000));
    let script = format!("{info}{font}{graphics}{events}{comment}{cue}{font}");
    let expected = format!("{info}{events}{cue}");
    assert_eq!(
        read_text(Format::Ass, script.as_bytes()),
        Ok(Text::Script(expected))
    );
}

#[test]
fn damaged_and_oversized_files_fail_only_the_choice() {
    for data in [
        b"\xff\xfe\x01".as_slice(),
        b"\xef\xbb\xbf\xff",
        b"00:01.0 --> 00:02.0\n\0",
        b"18446744073709551615:00:00.000 --> 00:02.0\nLine",
    ] {
        assert_eq!(read_text(Format::Srt, data), Err(Error::Unreadable));
    }
    let large = format!("00:01.000 --> 00:02.000\n{}", "a".repeat(65537));
    assert_eq!(
        read_text(Format::Srt, large.as_bytes()),
        Err(Error::TooLarge)
    );
    assert_eq!(
        read_text(Format::Ass, &vec![b' '; 10_000_001]),
        Err(Error::TooLarge)
    );
    let mut encoded = vec![0xff, 0xfe];
    encoded.extend([0x00, 0x30].repeat(3_333_334));
    assert_eq!(read_text(Format::Srt, &encoded), Err(Error::TooLarge));
    let header = format!("{}\n[Events]\nDialogue: x", " ".repeat(1 << 20));
    assert_eq!(
        read_text(Format::Ass, header.as_bytes()),
        Err(Error::TooLarge)
    );
    let item = "00:00.000 --> 00:01.000\nx\n\n";
    let mut file = item.repeat(100_000);
    let Ok(Text::Lines(valid)) = read_text(Format::Srt, file.as_bytes()) else {
        panic!()
    };
    assert_eq!(valid.len(), 100_000);
    file.push_str(item);
    assert_eq!(
        read_text(Format::Srt, file.as_bytes()),
        Err(Error::TooLarge)
    );
}

#[hegel::test(test_cases = 500)]
fn cut_and_changed_files_give_only_bounded_cues(tc: TestCase) {
    let mut bytes =
        b"\xef\xbb\xbf1\n00:01.234 --> 00:02.345\nOne\n\n2\n00:02.000 --> 00:03.000\nTwo".to_vec();
    let at = tc.draw(gs::integers::<usize>().max_value(bytes.len() - 1));
    if tc.draw(gs::booleans()) {
        bytes.truncate(at);
    } else {
        bytes[at] = tc.draw(gs::integers::<u8>());
    }
    for format in [Format::Srt, Format::WebVtt] {
        if let Ok(Text::Lines(lines)) = read_text(format, &bytes) {
            assert!((1..=2).contains(&lines.len()));
            assert!(lines.is_sorted_by_key(|line| line.start_ns));
            for line in lines {
                assert!((1..=65536).contains(&line.bytes.len()));
                assert!(str::from_utf8(&line.bytes).is_ok());
                let duration = line.duration_ns.unwrap();
                assert!(duration > 0 && line.start_ns.checked_add(duration).is_some());
            }
        }
    }
}
