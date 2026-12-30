use super::*;
use flate2::{Compression, write::ZlibEncoder};
use hegel::{Hegel, Settings, generators as gs};
use std::io::Write;

mod pictures;

struct Film {
    bytes: Vec<u8>,
    here: usize,
}

impl Available for Film {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    async fn read_at(&self, offset: u64, len: u32) -> Option<Bytes> {
        assert!((1..=super::super::MAX_READ).contains(&len));
        let end = offset + u64::from(len);
        assert!(end <= self.size());
        (end <= self.here as u64)
            .then(|| Bytes::copy_from_slice(&self.bytes[offset as usize..end as usize]))
    }
}

fn element(id: u32, data: &[u8]) -> Vec<u8> {
    let mut out = id
        .to_be_bytes()
        .into_iter()
        .skip_while(|&n| n == 0)
        .collect::<Vec<_>>();
    assert!(data.len() < (1 << 28) - 1);
    out.extend_from_slice(&(0x10000000 | data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn n(id: u32, value: u64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

fn join(id: u32, elements: &[Vec<u8>]) -> Vec<u8> {
    element(id, &elements.concat())
}

fn compressed(text: &[u8]) -> Vec<u8> {
    let mut pack = ZlibEncoder::new(Vec::new(), Compression::fast());
    pack.write_all(text).unwrap();
    pack.finish().unwrap()
}

fn film(flags: u8, pack: u8, direct: bool, times: &[(u64, u64)]) -> Film {
    with_packets(b"S_TEXT/WEBVTT", flags, pack, direct, times, |time| {
        format!("line {time}").into_bytes()
    })
}

fn with_packets(
    codec: &[u8],
    flags: u8,
    pack: u8,
    direct: bool,
    times: &[(u64, u64)],
    packet: impl Fn(u64) -> Vec<u8>,
) -> Film {
    let mut fields = vec![
        n(0xd7, 42),
        n(0x73c5, 912),
        n(0x83, 17),
        element(0x86, codec),
        n(0x55aa, u64::from(flags & 1)),
        n(0x55ab, u64::from(flags >> 1 & 1)),
        n(0x55af, u64::from(flags >> 2 & 1)),
    ];
    if pack != 0 {
        let settings = if pack == 1 {
            n(0x4254, 0)
        } else {
            [n(0x4254, 3), element(0x4255, b"line ")].concat()
        };
        fields.push(element(
            0x6d80,
            &element(0x6240, &element(0x5034, &settings)),
        ));
    }
    let sound = join(0xae, &[n(0xd7, 7), n(0x83, 2), element(0x86, b"A_OPUS")]);
    let tracks = join(0x1654ae6b, &[sound, join(0xae, &fields)]);
    let seek = |at| element(0x114d9b74, &join(0x4dbb, &[n(0x53ab, CUES), n(0x53ac, at)]));
    let mut segment = [seek(0), tracks].concat();
    let mut index = Vec::new();
    for &(time, duration) in times {
        let cluster = segment.len() as u64;
        let stamp = n(0xe7, time + 1);
        let mut position = vec![n(0xf7, 42), n(0xf1, cluster)];
        if duration != u64::MAX {
            position.push(n(0xb2, duration));
        }
        if direct {
            position.push(n(0xf0, stamp.len() as u64));
        }
        index.push(join(0xbb, &[n(0xb3, time), join(0xb7, &position)]));
        // Track 42, signed time -1, no lacing.
        let mut data = vec![0xaa, 0xff, 0xff, 0];
        let line = packet(time);
        match pack {
            1 => data.extend(compressed(&line)),
            2 => data.extend(line.strip_prefix(b"line ").unwrap()),
            _ => data.extend(line),
        }
        let group = if duration == u64::MAX {
            element(0xa3, &data)
        } else {
            join(0xa0, &[element(0xa1, &data), n(0x9b, duration)])
        };
        segment.extend(join(0x1f43b675, &[stamp, group]));
    }
    let pointer = seek(segment.len() as u64);
    segment[..pointer.len()].copy_from_slice(&pointer);
    segment.extend(join(0x1c53bb6b, &index));
    let bytes = [
        element(0x1a45dfa3, &element(0x4282, b"matroska")),
        element(0x18538067, &segment),
    ]
    .concat();
    Film {
        here: bytes.len(),
        bytes,
    }
}

#[tokio::test]
async fn a_delayed_line_can_begin_before_the_first_picture_after_a_jump() {
    const MS: u64 = 1_000_000;
    let file = film(0, 0, true, &[(9_000, 2_000)]);
    let head = head(&file).await.unwrap();
    // The player first sees this part of the film at 10 s. The demuxer
    // starts there, so only the index can supply the line beginning at 9 s.
    let picture = 10_000 * MS;
    let delay = 3_000 * MS;
    let Some(Lookup::Lines(lines)) = head.lines_before(&file, 42, picture - delay, picture).await
    else {
        panic!()
    };
    let showing = |now| {
        let at = now - delay;
        lines
            .iter()
            .find(|line| line.start_ns <= at && at - line.start_ns < line.duration_ns.unwrap())
            .map(|line| line.bytes.as_slice())
    };
    assert_eq!(showing(picture), None);
    assert_eq!(showing(picture + 2_000 * MS), Some(&b"line 9000"[..]));
    assert_eq!(showing(picture + 4_000 * MS), None);
}

#[test]
fn the_index_finds_exactly_the_lines_still_showing_after_a_jump() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    Hegel::new(|tc| {
        let flags = tc.draw(gs::integers::<u8>().max_value(7));
        let pack = tc.draw(gs::integers::<u8>().max_value(2));
        let direct = tc.draw(gs::booleans());
        let place = tc.draw(gs::integers::<u64>().max_value(40));
        let through = tc.draw(gs::integers::<u64>().min_value(place).max_value(40));
        let times: Vec<_> = (0..12)
            .map(|i| (i * 3, tc.draw(gs::integers::<u64>().max_value(40))))
            .collect();
        let mut file = film(flags, pack, direct, &times);
        let expected: Vec<_> = times
            .iter()
            .copied()
            .filter(|&(time, duration)| duration != 0 && time <= through && place < time + duration)
            .map(|(time, duration)| Line {
                start_ns: time * 1_000_000,
                duration_ns: Some(duration * 1_000_000),
                bytes: format!("line {time}").into_bytes(),
            })
            .collect();
        runtime.block_on(async {
            let head = head(&file).await.unwrap();
            let [track] = head.tracks.as_slice() else {
                panic!()
            };
            assert_eq!(track.number, 42);
            assert_eq!(track.uid, 912);
            assert!(track.webvtt);
            assert_eq!(track.forced, flags & 1 != 0);
            assert_eq!(track.hearing_impaired, flags & 2 != 0);
            assert_eq!(track.commentary, flags & 4 != 0);
            assert!(head.lines_before(&file, 1, 0, 0).await.is_none());
            let Some(Lookup::Lines(lines)) = head
                .lines_before(&file, 42, place * 1_000_000, through * 1_000_000)
                .await
            else {
                panic!()
            };
            assert_eq!(lines, expected);
            file.here -= 1;
            assert!(head.lines_before(&file, 42, 0, 0).await.is_none());
        });
    })
    .settings(Settings::new().test_cases(100))
    .run();
}

#[test]
fn empty_defaults_and_unreadable_neighbours_leave_unambiguous_marks() {
    Hegel::new(|tc| {
        let number = tc.draw(gs::integers::<u64>().min_value(1).max_value(100));
        let flag = tc.draw(gs::integers::<usize>().max_value(3));
        let fields = [0x55aa, 0x55ab, 0x55af, 0x56aa];
        let mut good = vec![n(0xd7, number), n(0x83, 17), element(0x86, b"S_TEXT/UTF8")];
        for id in fields {
            good.push(element(id, &[]));
        }
        let check = |neighbour: Vec<Vec<u8>>| {
            let entries = join(0x1654ae6b, &[join(0xae, &neighbour), join(0xae, &good)]);
            let info = element(0x1549a966, &element(0x2ad7b1, &[]));
            let bytes = [
                element(0x1a45dfa3, &element(0x4282, b"matroska")),
                join(0x18538067, &[info, entries]),
            ]
            .concat();
            parse(&bytes, bytes.len() as u64)
        };
        let mut bad = vec![element(fields[flag], &[1; 9]), n(0xd7, number + 1)];
        let head = check(bad.clone()).unwrap();
        assert_eq!(head.scale, 1_000_000);
        let [only] = head.tracks.as_slice() else {
            panic!()
        };
        assert_eq!(only.number, number);
        assert!(only.kind == Some(Kind::Text));
        assert!(!only.forced && !only.hearing_impaired && !only.commentary);
        bad[1] = n(0xd7, number);
        assert!(check(bad).is_none());
        assert!(check(vec![n(0xd7, 101), n(0xd7, 101)]).is_none());
    })
    .run();
}

#[test]
fn short_and_changed_elements_never_read_beyond_the_film() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    Hegel::new(|tc| {
        let mut file = film(7, 0, true, &[(1, 20), (3, 4)]);
        let last = file.bytes.len() - 1;
        let at = tc.draw(gs::integers::<usize>().max_value(last));
        if tc.draw(gs::booleans()) {
            file.bytes.truncate(at);
        } else {
            file.bytes[at] = tc.draw(gs::integers::<u8>());
        }
        runtime.block_on(async {
            if let Some(head) = head(&file).await {
                assert!(head.tracks.len() <= 100);
                if let Some(Lookup::Lines(lines)) =
                    head.lines_before(&file, 42, 2_000_000, 4_000_000).await
                {
                    assert!(lines.len() <= 256);
                    assert!(lines.iter().all(|l| l.bytes.len() <= TEXT));
                }
            }
        });
    })
    .settings(Settings::new().test_cases(500))
    .run();
}

#[tokio::test]
async fn one_cluster_can_hold_two_signs_and_a_later_line_without_positions() {
    let mut file = film(0, 0, false, &[(1, 30)]);
    let mut head = head(&file).await.unwrap();
    let cluster = file
        .bytes
        .windows(4)
        .position(|b| b == b"\x1f\x43\xb6\x75")
        .unwrap();
    let at = cluster as u64 - head.start;
    file.bytes.truncate(cluster);
    let group = |data: &[u8]| join(0xa0, &[element(0xa1, data), n(0x9b, 30)]);
    file.bytes.extend(join(
        0x1f43b675,
        &[
            n(0xe7, 0),
            group(b"\xaa\0\x01\0north"),
            group(b"\xaa\0\x01\0south"),
            group(b"\xaa\0\x02\0unindexed"),
            group(b"\x87\0\x03\0other track"),
            group(b"\xaa\0\x03\0later"),
        ],
    ));
    head.cues = Some(file.size());
    let point = |time| {
        join(
            0xbb,
            &[
                n(0xb3, time),
                join(0xb7, &[n(0xf7, 42), n(0xf1, at), n(0xb2, 30)]),
            ],
        )
    };
    file.bytes.extend(join(0x1c53bb6b, &[point(1), point(3)]));
    file.here = file.bytes.len();
    head.end = file.size();
    let Some(Lookup::Lines(lines)) = head.lines_before(&file, 42, 1_000_000, 3_000_000).await
    else {
        panic!()
    };
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].bytes, b"north");
    assert_eq!(lines[1].bytes, b"south");
    assert_eq!(lines[2].bytes, b"later");
}

#[tokio::test]
async fn the_latest_overlaps_fit_and_excess_bytes_are_refused() {
    let times: Vec<_> = (0..300).map(|i| (i, 500)).collect();
    let mut file = film(0, 0, true, &times);
    let head = head(&file).await.unwrap();
    let Some(Lookup::Lines(lines)) = head.lines_before(&file, 42, 300_000_000, 300_000_000).await
    else {
        panic!()
    };
    assert_eq!(lines.len(), 256);
    assert_eq!(lines[0].bytes, b"line 44");
    assert_eq!(lines[255].bytes, b"line 299");
    let Some(Lookup::Lines(lines)) = head.lines_before(&file, 42, 4_000_000, 300_000_000).await
    else {
        panic!()
    };
    assert_eq!(lines.len(), 256);
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(line.start_ns, i as u64 * 1_000_000);
    }
    let size = head.cues.unwrap() as usize + 4;
    for length in [file.size() as u32, (16 << 20) + 1] {
        file.bytes[size..size + 4].copy_from_slice(&(0x10000000 | length).to_be_bytes());
        assert!(matches!(
            head.lines_before(&file, 42, 0, 0).await,
            Some(Lookup::TooLarge)
        ));
    }
    assert!(
        Packing::Zlib
            .unpack(&compressed(&vec![0; TEXT + 1]), TEXT)
            .is_none()
    );
    assert_eq!(
        Packing::Zlib
            .unpack(&compressed(&vec![1; TEXT]), TEXT)
            .unwrap()
            .len(),
        TEXT
    );
    let mut data = compressed(b"words");
    data.pop();
    assert!(Packing::Zlib.unpack(&data, TEXT).is_none());
    let mut data = compressed(b"words");
    data.push(0);
    assert!(Packing::Zlib.unpack(&data, TEXT).is_none());
}
