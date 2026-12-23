//! Observe H's refusal state through two Full completions at the same cut.
//! The high range establishes a common history. In the low range L may
//! acquire the last missing entry elsewhere between Select and its key read.
//! H sees exactly the same inputs except for that singleton exchange.
use super::*;

struct Half {
    shared: Vec<Key>,
    offers: Vec<(Key, SignedEnvelope)>,
}

impl Half {
    fn advertised(&self) -> Vec<Key> {
        let mut keys = self.shared.clone();
        keys.extend(self.offers.iter().map(|row| row.0));
        keys.sort_unstable_by(|a, b| b.cmp(a));
        keys
    }
}

fn draw(tc: &TestCase, a: AudienceId) -> [Half; 2] {
    // At 257 keys we get two separately selectable ranges. Put a common
    // key between successive high offers: one Request still takes them all.
    let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
    let mut common = rows(Set::Entries, 257 - n - 1, tc.draw(gs::integers::<u8>()));
    let low = common.split_off(common.len() - common.len() / 2);
    let hour = tc.draw(gs::integers::<i64>().min_value(-100).max_value(100));
    let mut offers = Vec::new();
    for (i, separator) in common.iter_mut().take(n).enumerate() {
        let seq = u64::try_from(i + 1).unwrap();
        let h = hour - 2 * i64::try_from(i).unwrap();
        offers.push(entry(a, pick(tc, &[2, 3, 3]), seq, h));
        if i > 0 {
            *separator = Key::Entry(Hour::new(h + 1).unwrap(), separator.id());
        }
    }
    common.sort_unstable_by(|a, b| b.cmp(a));
    let low_hour = Hour::MIN.value() + tc.draw(gs::integers::<i64>().min_value(1).max_value(100));
    let last = entry(
        a,
        pick(tc, &[2, 3]),
        u64::try_from(n + 1).unwrap(),
        low_hour,
    );
    [
        Half {
            shared: low,
            offers: vec![last],
        },
        Half {
            shared: common,
            offers,
        },
    ]
}

fn split(l: &mut Side, h: &mut Side, pages: &[Half; 2]) -> [Range; 2] {
    let whole = [Range::whole(Set::Entries)];
    let [lo, hi] = pages;
    let local = [hi.shared.as_slice(), lo.shared.as_slice()].concat();
    let remote = [hi.advertised(), lo.advertised()].concat();
    assert_eq!(remote.len(), 257);
    select(l, h, &whole, summary(&local));
    h.step(Input::Fingerprint(summary(&remote)), &whole);
    let first = Hour::MIN.value();
    let middle = Hour::new(first + (Hour::MAX.value() - first + 1) / 2).unwrap();
    let edge = Some(Key::Entry(middle, EntryHash::from_bytes([0; 32])));
    let stack = [
        Range::new(Set::Entries, None, edge).unwrap(),
        Range::new(Set::Entries, edge, None).unwrap(),
    ];
    assert!(matches!(h.work, Work::Children(r) if r==stack));
    for (range, page) in stack.iter().zip(pages) {
        assert!(page.advertised().iter().all(|&k| range.contains(k)));
    }
    let children = pages.each_ref().map(|p| summary(&p.advertised()));
    h.step(Input::Children(children), &whole);
    l.frame(h.send(Message::Split(children), &whole), &whole);
    assert!(matches!(l.work, Work::Children(r) if r==stack));
    l.step(
        Input::Children(pages.each_ref().map(|p| summary(&p.shared))),
        &stack,
    );
    h.frame(l.send(Message::Difference([true, true]), &stack), &stack);
    stack
}

fn complete(
    ends: &mut [Side; 2],
    pages: &[Half; 2],
    include_last: bool,
) -> (bool, Option<DeviceId>) {
    let [l, h] = ends;
    let id = h.start.binding.id;
    assert_eq!(id.peer, l.local);
    assert_eq!(h.trust.session(id.peer, id.audience), SyncScope::Full);
    assert!(h.trust.rights(id.peer, id.audience).reads);
    let mut setup = Trace::default();
    entries(l, h, &mut setup);
    let stack = split(l, h, pages);
    let recount = BTreeSet::from([DEVICES[2], DEVICES[3]]);
    let mut expected_proof = true;
    let mut last = None;
    for i in [1, 0] {
        let pending = &stack[..=i];
        let next = &stack[..i];
        let page = &pages[i];
        let advertised = page.advertised();
        select(l, h, pending, summary(&page.shared));
        h.step(Input::Fingerprint(summary(&advertised)), pending);
        assert!(matches!(h.work,Work::Keys(r,None) if r==stack[i]));
        h.step(Input::Keys(advertised.clone()), pending);
        l.frame(h.send(Message::Ids(advertised.clone()), pending), pending);
        assert!(matches!(l.work,Work::Keys(r,None) if r==stack[i]));
        if i == 0 && !include_last {
            // L finishes recount and gets this key elsewhere while Select
            // is in flight. A room wake waits for the pass to finish (§6).
            l.step(Input::Keys(advertised), next);
        } else {
            l.step(Input::Keys(page.shared.clone()), pending);
            let wanted = page.offers.iter().map(|row| row.0).collect();
            h.frame(l.send(Message::Request(wanted), pending), pending);
            let ack = records(h, l, pending, &page.offers, &recount, &mut setup);
            let ack = l.send(ack, next);
            let refused = page.offers.iter().map(|(_, env)| Ack {
                id: record_id(env),
                outcome: Outcome::RefusedCap,
            });
            assert_eq!(ack, Message::Ack(refused.collect()));
            h.frame(ack, pending);
            assert!(matches!(h.work, Work::Read));
            for (_, env) in &page.offers {
                expected_proof &= env.signer != h.local;
                if i == 0 {
                    assert!(last.replace(env.signer).is_none());
                }
            }
        }
        h.frame(l.send(Message::End(stack[i]), next), next);
    }
    // At least one high refusal makes the two Done frames identical too.
    let done = Message::Done { complete: false };
    h.frame(l.send(done.clone(), &[]), &[]);
    l.frame(h.send(done, &[]), &[]);
    l.check_proof(true, false, false);
    h.check_proof(true, false, expected_proof);
    let Work::Complete(c) = &h.work else {
        unreachable!()
    };
    (c.full_cut.is_some(), last)
}

pub(super) fn history(tc: &TestCase, t: &mut Trace) {
    let body = group(tc.draw(gs::integers::<u32>()));
    let pages = draw(tc, body.id());
    let mut ends = holders(tc, &body, 258);
    let (before, omitted) = complete(&mut ends, &pages, false);
    assert_eq!(omitted, None);
    // Reuse both exact Start values, handles and authority. No new draws,
    // new session, or Pair transitions between the two Walk evaluations.
    for side in &mut ends {
        (side.walk, side.work) = Walk::begin(side.start, &side.keeper, &side.trust).unwrap();
    }
    let (after, signer) = complete(&mut ends, &pages, true);
    let own = signer.unwrap() == ends[1].local;
    let (from, event, to) = match (before, own, after) {
        (true, false, true) => ("clear", "relayOnly", "clear"),
        (true, true, false) => ("clear", "own", "refused"),
        (false, false, false) => ("refused", "relay", "refused"),
        (false, true, false) => ("refused", "own", "refused"),
        _ => panic!("unexpected change in proof eligibility"),
    };
    t.observed("R", "refusal", from, event, to);
}
