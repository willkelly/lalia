use super::*;

const PGS: &[u8] = b"S_HDMV/PGS";
const END: &[u8] = b"\x80\0\0";

fn segment(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
    out.extend(data);
    out
}

// A 2 by 1 sign on a 320 by 180 canvas. A normal update keeps the
// object and changes only its colour. A clear has no objects.
fn display(state: u8, version: u8, clear: bool) -> Vec<u8> {
    let update = state == 0 && !clear;
    let mut pcs = vec![
        1,
        64,
        0,
        180,
        16,
        0,
        version,
        state,
        u8::from(update) << 7,
        0,
    ];
    pcs.push(u8::from(!clear));
    if !clear {
        pcs.extend([0, 0, 0, 0, 0, 90, 0, 90]);
    }
    let mut packet = segment(0x16, &pcs);
    if !clear {
        packet.extend(segment(0x14, &[0, version, 1, version, 128, 128, 255]));
        if !update {
            packet.extend(segment(
                0x15,
                &[0, 0, 0, 192, 0, 0, 8, 0, 2, 0, 1, 1, 1, 0, 0],
            ));
        }
    }
    packet.extend(END);
    packet
}

async fn lookup(file: &Film, time: u64) -> Vec<Line> {
    through(file, time, time).await
}

async fn through(file: &Film, time: u64, end: u64) -> Vec<Line> {
    let head = head(file).await.unwrap();
    let Some(Lookup::Lines(lines)) = head
        .lines_before(file, 42, time * 1_000_000, end * 1_000_000)
        .await
    else {
        panic!("missing picture lookup")
    };
    assert!(lines.iter().all(|line| line.duration_ns.is_none()));
    lines
}

#[tokio::test]
async fn a_jump_replays_from_the_latest_acquisition_including_palette_and_clear() {
    let packet = |time| match time {
        1 => display(0x80, 1, false),
        4 => display(0x40, 2, false),
        7 => display(0, 3, false),
        _ => display(0, 4, true),
    };
    for direct in [false, true] {
        for pack in [0, 1] {
            let times = [(1, u64::MAX), (4, 1), (7, u64::MAX), (10, u64::MAX)];
            let file = with_packets(PGS, 0, pack, direct, &times, packet);
            let head = head(&file).await.unwrap();
            assert!(head.lines_before(&file, 42, 0, 0).await.is_none());
            assert_eq!(through(&file, 0, 3).await, lookup(&file, 3).await);
            assert_eq!(through(&file, 4, 10).await, lookup(&file, 10).await);
            for (time, wanted) in [(3, &[1][..]), (4, &[4]), (9, &[4, 7]), (10, &[4, 7, 10])] {
                let got = lookup(&file, time).await;
                let expected: Vec<_> = wanted
                    .iter()
                    .map(|&at| Line {
                        start_ns: at * 1_000_000,
                        bytes: packet(at),
                        duration_ns: None,
                    })
                    .collect();
                assert_eq!(got, expected);
            }
        }
    }
}

#[tokio::test]
async fn the_start_must_be_among_the_last_sixteen_packets() {
    let times: Vec<_> = (1..=18).map(|t| (t, u64::MAX)).collect();
    let file = with_packets(PGS, 0, 1, true, &times, |t| {
        display(if t == 1 || t == 18 { 0x80 } else { 0 }, t as u8, false)
    });
    assert_eq!(lookup(&file, 16).await.len(), 16);
    assert!(lookup(&file, 17).await.is_empty());
    assert_eq!(lookup(&file, 18).await.len(), 1);
    assert_eq!(through(&file, 16, 18).await.len(), 18);
    assert_eq!(through(&file, 17, 18).await, lookup(&file, 18).await);
}

#[tokio::test]
async fn following_packets_share_the_budget_with_replay() {
    let times: Vec<_> = (1..=520).map(|t| (t, u64::MAX)).collect();
    let file = with_packets(PGS, 0, 0, true, &times, |t| {
        display(if t == 1 { 0x80 } else { 0 }, t as u8, false)
    });
    for place in [0, 16] {
        let lines = through(&file, place, 520).await;
        let packets = before_gap(&lines, 513);
        assert_eq!(packets.len(), 512);
        for (line, t) in packets.iter().zip(1..) {
            assert_eq!(line.start_ns, t * 1_000_000);
        }
    }
}

fn before_gap(lines: &[Line], time: u64) -> &[Line] {
    let (gap, packets) = lines.split_last().unwrap();
    assert_eq!(gap.start_ns, time * 1_000_000);
    assert!(gap.bytes.is_empty());
    assert!(packets.iter().all(|line| !line.bytes.is_empty()));
    packets
}

#[tokio::test]
async fn a_missing_or_unfinished_update_never_returns_half_a_picture() {
    for broken in [
        vec![],
        vec![0x16, 255, 255],
        display(0, 2, false)[..22].to_vec(),
    ] {
        let file = with_packets(
            PGS,
            0,
            0,
            false,
            &[(1, 1), (2, 1), (3, 1), (4, 1)],
            |t| match t {
                1 | 4 => display(0x80, t as u8, false),
                2 => broken.clone(),
                _ => display(0, 3, false),
            },
        );
        assert!(lookup(&file, 2).await.is_empty());
        assert!(lookup(&file, 3).await.is_empty());
        assert_eq!(lookup(&file, 4).await.len(), 1);
        let lines = through(&file, 1, 4).await;
        assert_eq!(before_gap(&lines, 2), lookup(&file, 1).await);
    }
    let file = with_packets(PGS, 0, 0, true, &[(1, 1), (2, 1), (3, 1), (4, 1)], |t| {
        display(if t == 1 || t == 4 { 0x80 } else { 0 }, t as u8, false)
    });
    let second = file
        .bytes
        .windows(4)
        .enumerate()
        .filter(|(_, b)| *b == b"\x1f\x43\xb6\x75")
        .nth(1)
        .unwrap()
        .0;
    struct Gap<'a>(&'a Film, u64);
    impl Available for Gap<'_> {
        fn size(&self) -> u64 {
            self.0.size()
        }
        async fn read_at(&self, offset: u64, len: u32) -> Option<Bytes> {
            if (offset..offset + u64::from(len)).contains(&self.1) {
                return None;
            }
            self.0.read_at(offset, len).await
        }
    }
    let mut head = head(&file).await.unwrap();
    let gap = Gap(&file, second as u64);
    for (time, end, count) in [(3, 3, 0), (4, 4, 1), (1, 4, 1), (0, 4, 1)] {
        let Some(Lookup::Lines(lines)) = head
            .lines_before(&gap, 42, time * 1_000_000, end * 1_000_000)
            .await
        else {
            panic!()
        };
        let packets = if end > time {
            assert_eq!(lines[0].start_ns, 1_000_000);
            before_gap(&lines, 2)
        } else {
            &lines
        };
        assert_eq!(packets.len(), count);
    }
    let missing_index = Gap(&file, head.cues.unwrap());
    assert!(
        head.lines_before(&missing_index, 42, 3_000_000, 3_000_000)
            .await
            .is_none()
    );
    // A readable index of another track also permits cached pictures.
    let mut other = file;
    other.bytes.truncate(head.cues.unwrap() as usize);
    let position = join(0xb7, &[n(0xf7, 7), n(0xf1, 0)]);
    let point = join(0xbb, &[n(0xb3, 1), position]);
    other.bytes.extend(element(0x1c53bb6b, &point));
    other.here = other.bytes.len();
    head.end = other.size();
    assert!(
        head.lines_before(&other, 42, 3_000_000, 3_000_000)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn segments_at_the_same_time_keep_file_order_with_or_without_positions() {
    let first = display(0x80, 1, false);
    let update = display(0, 2, false);
    let packets = [(1, &first[..22]), (1, &first[22..]), (2, &update[..])];
    for positions in 0..8 {
        let mut file = with_packets(PGS, 0, 0, false, &[(1, 1)], |_| first.clone());
        let mut head = head(&file).await.unwrap();
        let cluster = file
            .bytes
            .windows(4)
            .position(|b| b == b"\x1f\x43\xb6\x75")
            .unwrap();
        file.bytes.truncate(cluster);
        let mut data = n(0xe7, 0);
        let mut cues = Vec::new();
        for (i, (time, packet)) in packets.into_iter().enumerate() {
            let mut position = vec![n(0xf7, 42), n(0xf1, cluster as u64 - head.start)];
            if positions & (1 << i) != 0 {
                position.push(n(0xf0, data.len() as u64));
            }
            cues.extend(join(0xbb, &[n(0xb3, time), join(0xb7, &position)]));
            let mut block = vec![0xaa, 0, time as u8, 0];
            block.extend(packet);
            data.extend(element(0xa3, &block));
        }
        file.bytes.extend(element(0x1f43b675, &data));
        head.cues = Some(file.size());
        file.bytes.extend(element(0x1c53bb6b, &cues));
        file.here = file.bytes.len();
        head.end = file.size();
        for place in 0..=2 {
            let Some(Lookup::Lines(lines)) = head
                .lines_before(&file, 42, place * 1_000_000, 2_000_000)
                .await
            else {
                panic!()
            };
            let got: Vec<_> = lines
                .iter()
                .map(|line| (line.start_ns / 1_000_000, line.bytes.as_slice()))
                .collect();
            assert_eq!(got, packets);
        }
        // Even if only the later time refers to the whole cluster, losing
        // that cluster must leave a gap at the earlier, positioned packet.
        file.bytes[cluster] = 0;
        let Some(Lookup::Lines(lines)) = head.lines_before(&file, 42, 0, 2_000_000).await else {
            panic!()
        };
        assert!(before_gap(&lines, 1).is_empty());
    }
}

#[tokio::test]
async fn picture_limits_count_unpacked_bytes() {
    // Fill whole object segments up to the byte boundary. The index
    // checks framing, not the pixels or their run lengths.
    let large = |size: usize| {
        let mut packet = display(0x80, 1, false);
        packet.truncate(packet.len() - END.len());
        while packet.len() + END.len() < size {
            let remaining = size - packet.len() - END.len();
            packet.extend(segment(0x15, &vec![0; (remaining - 3).min(65533)]));
        }
        packet.extend(END);
        packet
    };
    for excess in [0, 1] {
        let file = with_packets(PGS, 0, 1, true, &[(1, 0)], |_| large(PICTURE + excess));
        assert_eq!(lookup(&file, 1).await.len(), 1 - excess);
    }
    let times: Vec<_> = (1..=5).map(|t| (t, u64::MAX)).collect();
    let file = with_packets(PGS, 0, 1, true, &times, |t| {
        let mut packet = large(PICTURE);
        if t != 1 {
            packet[10] = 0;
        }
        packet
    });
    assert_eq!(lookup(&file, 4).await.len(), 4);
    assert_eq!(before_gap(&through(&file, 2, 5).await, 5).len(), 4);
    assert!(lookup(&file, 5).await.is_empty());
}

#[tokio::test]
async fn vobsub_keeps_only_the_latest_packet_with_its_own_stop_command() {
    let dvd = |time: u64| {
        // Length, control offset, then a dated stop pointing to itself.
        vec![0, 10, 0, 4, 0, time as u8, 0, 4, 2, 255]
    };
    let file = with_packets(b"S_VOBSUB", 0, 0, true, &[(1, 100), (2, 1), (7, 5)], dvd);
    let head = head(&file).await.unwrap();
    assert!(head.lines_before(&file, 42, 0, 0).await.is_none());
    let range = through(&file, 2, 7).await;
    assert_eq!(range.len(), 2);
    assert_eq!(range[0].bytes, dvd(2));
    assert_eq!(range[1].bytes, dvd(7));
    let got = lookup(&file, 5).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].start_ns, 2_000_000);
    assert_eq!(got[0].bytes, dvd(2));
}
