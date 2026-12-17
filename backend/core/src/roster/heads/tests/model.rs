use super::*;
use hegel::{TestCase, generators as gs};
use std::{cmp::Reverse, sync::LazyLock};

static ROSTER: LazyLock<Roster> =
    LazyLock::new(|| founder().invite(&key(1), account(22, &[2, 3])).unwrap());

type Packets = [(Wire, Vec<u8>); 4];

fn sign(d: u8) -> (PostGrant, Packets) {
    let author = grant(&ROSTER, d);
    let mut safe = Channel::from_roster(&ROSTER).unwrap();
    let mut general = General::open(&ROSTER).unwrap();
    let packets = ["first", "bridge", "left", "right"].map(|id| {
        let a = compose(&safe, &author, d, id);
        let b = ordinary(&general, &ROSTER, d, id);
        if matches!(id, "first" | "bridge") {
            receive(&mut safe, a.clone());
            deliver(&mut general, &ROSTER, &b);
        }
        (a, b)
    });
    (author, packets)
}

// Each writer signs first -> bridge -> {left, right}. Vary the reader's
// subset independently per stream. Count links from the delivery choices,
// without consulting the channel's predecessor index.
fn runs(tc: &TestCase, mut deliver: impl FnMut(usize) -> Id) -> Vec<(usize, u64, Id)> {
    let (first, left) = if tc.draw(gs::booleans()) {
        (deliver(0), deliver(2))
    } else {
        let left = deliver(2);
        (deliver(0), left)
    };
    let mut tips = vec![];
    let length = if tc.draw(gs::booleans()) {
        deliver(1);
        3
    } else {
        tips.push((1, 1, first));
        1
    };
    tips.push((length, 3, left));
    if tc.draw(gs::booleans()) {
        tips.push((length, 3, deliver(3)));
    }
    tips.sort_by_key(|&(length, _, event)| (Reverse(length), event));
    tips
}

#[hegel::test(test_cases = 100)]
fn combined_tips_follow_held_links_and_give_each_stream_a_turn(tc: TestCase) {
    static STREAMS: LazyLock<[(PostGrant, Packets); 2]> = LazyLock::new(|| [2, 3].map(sign));
    let roster = &*ROSTER;
    let author = &STREAMS[0].0;
    let target = author.account;
    let ordinary_chat = roster.general_conversation().unwrap();
    let mut safe = Channel::from_roster(roster).unwrap();
    let mut general = General::open(roster).unwrap();
    let mut ranked = vec![];
    for (author, packets) in STREAMS.iter() {
        let safe_runs = runs(&tc, |i| receive(&mut safe, packets[i].0.clone()));
        let general_runs = runs(&tc, |i| deliver(&mut general, roster, &packets[i].1));
        for (conversation, channel, tips) in [
            (SAFE, &safe, safe_runs),
            (ordinary_chat, general.history(), general_runs),
        ] {
            for (i, (length, sequence, event)) in tips.into_iter().enumerate() {
                let rank = (i != 0, Reverse(length), event);
                let stream = (conversation, author.device);
                ranked.push((rank, stream, head(channel, author, sequence, event)));
            }
        }
    }
    ranked.sort_by_key(|t| t.0);
    let limit = tc.draw(
        gs::integers::<usize>()
            .min_value(1)
            .max_value(ranked.len() - 1),
    );
    let expected = |count| {
        let mut tips: Vec<_> = ranked.iter().take(count).map(|t| t.2.clone()).collect();
        tips.sort_by_key(|h| (h.device, h.sequence, h.event));
        tips
    };
    let (all, skipped) = roster
        .removal_heads(target, &[&safe, general.history()], None)
        .unwrap();
    assert_eq!(all, expected(ranked.len()));
    assert!(skipped.is_empty());
    let mut omitted = SkippedRuns::new();
    for (_, stream, _) in &ranked[limit..] {
        *omitted.entry(*stream).or_default() += 1;
    }
    for order in [[&safe, general.history()], [general.history(), &safe]] {
        let budget = Budget {
            tips: limit,
            ..Budget::share(1, 3).unwrap()
        };
        let (chosen, skipped) = roster
            .select_heads(target, None, &order, |id| roster.has_control(id), budget)
            .unwrap();
        assert_eq!(chosen, expected(limit));
        assert_eq!(skipped, omitted);
    }

    // Even equal device and sequence cannot substitute another chat's proof.
    roster.remove(&key(21), target, &all).unwrap();
    let third = |chat| {
        let (_, _, tip) = ranked
            .iter()
            .find(|(_, stream, h)| *stream == (chat, author.device) && h.sequence == 3)
            .unwrap();
        tip.clone()
    };
    let mut wrong = third(SAFE);
    wrong.header = third(ordinary_chat).header;
    assert_eq!(
        roster.remove(&key(21), target, &[wrong]).unwrap_err(),
        Error::InvalidProof
    );
}

#[test]
fn normal_tip_precedes_a_longer_large_run_when_only_one_fits() {
    let roster = &*ROSTER;
    let author = grant(roster, 2);
    let mut safe = Channel::from_roster(roster).unwrap();
    post(&mut safe, &author, 2, "prefix");
    let wire = resign(compose(&safe, &author, 2, "large"), |fields| {
        fields[12] = Map(vec![("payload".into(), Bytes(vec![7; 8192]))]);
    });
    let event = receive(&mut safe, wire);
    let large = head(&safe, &author, 2, event);
    let mut general = General::open(roster).unwrap();
    let wire = ordinary(&general, roster, 3, "normal");
    let event = deliver(&mut general, roster, &wire);
    let normal = head(general.history(), &grant(roster, 3), 1, event);

    // Widest frontier for which a trustee can still submit the large tip.
    let cost = JSON_HEAD + 2 * large.header.bytes().unwrap().len();
    let parents = (4 * 1024 * 1024 - 5 * OVERHEAD - 3 * cost) / JSON_ID;
    let limit = Error::Record(signed::Error::Limit);
    check_share(parents, std::slice::from_ref(&large)).unwrap();
    assert_eq!(
        check_share(parents + 1, std::slice::from_ref(&large)),
        Err(limit)
    );
    let mut both = [large, normal.clone()];
    for channels in [[&safe, general.history()], [general.history(), &safe]] {
        assert_eq!(check_share(parents, &both), Err(limit));
        both.reverse();
        let budget = Budget::share(parents, 3).unwrap();
        let (chosen, skipped) = roster
            .select_heads(author.account, None, &channels, |_| true, budget)
            .unwrap();
        check_share(parents, &chosen).unwrap();
        assert_eq!(chosen, std::slice::from_ref(&normal));
        assert_eq!(skipped, SkippedRuns::from([((SAFE, author.device), 1)]));
    }
}

#[test]
fn oversized_shares_are_rejected_before_decoding_headers() {
    let invalid = Head {
        device: [0; 32],
        sequence: 1,
        event: [0; 32],
        header: serde_json::from_str(r#"{"safe":"?"}"#).unwrap(),
    };
    let tips = vec![invalid; MAX_TIPS / 3 + 1];
    assert_eq!(
        check_share(1, &tips[..tips.len() - 1]),
        Err(Error::InvalidProof)
    );
    assert_eq!(
        check_share(1, &tips),
        Err(Error::Record(signed::Error::Limit))
    );
}
