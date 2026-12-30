use std::fmt::Write;
use std::sync::Arc;

use super::*;

const HEADER: &str = "size: 720x480\npalette: 000000,111111,222222,333333,444444,555555,666666,777777,888888,999999,aaaaaa,bbbbbb,cccccc,dddddd,eeeeee,ffffff\n";
const SECOND: u64 = 1_000_000_000;

fn pes(data: &mut Vec<u8>, id: u8, payload: &[u8]) {
    data.extend([0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 3, 0xf8]);
    data.extend([
        0,
        0,
        1,
        0xbd,
        0,
        u8::try_from(payload.len() + 4).unwrap(),
        0x80,
        0,
        0,
        0x20 + id,
    ]);
    data.extend(payload);
}

fn packet(mark: u8) -> [u8; 10] {
    [0, 10, 0, 5, mark, 0, 0, 0, 5, 255]
}

#[hegel::test(test_cases = 100)]
fn interleaved_dvd_pictures_follow_the_chosen_stream_and_time(tc: TestCase) {
    let mut data = Vec::new();
    let mut blocks = [
        "id: en, index: 3\n".to_owned(),
        "id: en, index: 7\n".to_owned(),
    ];
    let mut model = [Vec::new(), Vec::new()];
    for i in 0..tc.draw(gs::integers::<u8>().min_value(2).max_value(16)) {
        let mut tails = [(0, 0, packet(0)); 2];
        let first = usize::from(tc.draw(gs::booleans()));
        for j in [first, 1 - first] {
            let time = tc.draw(gs::integers::<u64>().max_value(20));
            let split = tc.draw(gs::integers::<usize>().min_value(1).max_value(9));
            let (id, mark) = if j == 0 { (3, i) } else { (7, 100 + i) };
            let p = packet(mark);
            writeln!(
                blocks[j],
                "timestamp: 00:00:{time:02}:000, filepos: {:09x}",
                data.len()
            )
            .unwrap();
            model[j].push((time * SECOND, p));
            pes(&mut data, id, &p[..split]);
            tails[j] = (id, split, p);
        }
        if tc.draw(gs::booleans()) {
            tails.reverse();
        }
        for (id, split, p) in tails {
            pes(&mut data, id, &p[split..]);
        }
    }
    let idx = format!("{HEADER}{}", blocks.concat());
    let index = Index::read(idx.as_bytes(), data.len()).unwrap();
    assert_eq!(index.streams().collect::<Vec<_>>(), [(3, "en"), (7, "en")]);
    let dvd = Arc::new(index).pair(data.into());
    let place = tc.draw(gs::integers::<u64>().max_value(22 * SECOND));
    for (id, entries) in [3, 7].into_iter().zip(model) {
        let got = dvd.at(id, place).unwrap();
        let expected = entries.iter().filter(|e| e.0 <= place).max_by_key(|e| e.0);
        assert_eq!(got.start_ns, expected.map_or(0, |e| e.0));
        assert_eq!(got.packet, expected.map_or(&[][..], |e| &e.1[..]));
        assert_eq!(
            got.next_ns,
            entries
                .iter()
                .map(|e| e.0)
                .filter(|&t| t > place)
                .min()
                .unwrap_or(u64::MAX)
        );
    }
}

#[test]
fn a_bad_dvd_entry_clears_until_the_next_picture() {
    let mut data = Vec::new();
    let mut idx = format!(
        "{HEADER}custom colors: ON, tridx: 0000\nfile: anything\nid: fr, index: 0\ndelay: +00:00:02:000\ndelay: -00:00:01:000\n"
    );
    for (time, id, len) in [(0, 0, 10), (1, 0, 4), (2, 0, 10), (3, 1, 10), (4, 0, 10)] {
        writeln!(
            idx,
            "timestamp: 00:00:0{time}:000, filepos: {:x}",
            data.len()
        )
        .unwrap();
        pes(&mut data, id, &packet(time)[..len]);
    }
    idx.push_str("timestamp: 00:00:05:000, filepos: fffffff\n");
    let no_palette = idx.replace(HEADER, "size: 720x480\n");
    for bad in [
        idx.split_once('\n').unwrap().1,
        &idx[HEADER.len()..],
        &no_palette,
    ] {
        assert_eq!(
            Index::read(bad.as_bytes(), data.len()).unwrap_err(),
            Error::Unreadable
        );
    }
    assert_eq!(
        Index::read(idx.as_bytes(), SUB + 1).unwrap_err(),
        Error::TooLarge
    );
    let dvd = Arc::new(Index::read(idx.as_bytes(), data.len()).unwrap()).pair(data.into());
    assert!(dvd.at(1, 0).is_none());
    for t in 0..=6 {
        let p = dvd.at(0, t * SECOND).unwrap();
        assert_eq!(p.header, HEADER);
        assert_eq!(p.next_ns, if t == 6 { u64::MAX } else { (t + 1) * SECOND });
        if t % 2 == 0 {
            assert!(p.packet.is_empty());
        } else {
            assert_eq!(p.packet, packet(u8::try_from(t - 1).unwrap()));
        }
    }
}
