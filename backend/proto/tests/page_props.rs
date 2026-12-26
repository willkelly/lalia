//! A page gives back exactly what went in, and every device judges it alike
//! (`doc/design/pages.md`, section 2).

use hegel::{TestCase, generators as gs};
use lalia_proto::ids::EventId;
use lalia_proto::page::{MAX_MESSAGES, MAX_UNPACKED, Message, PageError, pack, unpack};
use lalia_proto::sync_gate::FeatureLabel;
use minicbor::Encoder;
use miniz_oxide::deflate::compress_to_vec;

fn message(tc: &TestCase, index: usize, before: u64) -> Message {
    let mut event = [0; 16];
    event[..8].copy_from_slice(&tc.draw(gs::integers::<u64>()).to_be_bytes());
    event[8..].copy_from_slice(&index.to_be_bytes());
    let tag = tc.draw(gs::integers::<u32>().max_value(40));
    Message {
        event: EventId::from_bytes(event),
        sequence: before + tc.draw(gs::integers::<u64>().min_value(1).max_value(1 << 40)),
        // Also one that this version does not know.
        feature: FeatureLabel::from_tag(if tag == 7 { 0 } else { tag }),
        payload: tc.draw(gs::vecs(gs::integers::<u8>()).max_size(40)),
    }
}

fn messages(tc: &TestCase, n: usize) -> Vec<Message> {
    let mut all: Vec<Message> = Vec::with_capacity(n);
    for i in 0..n {
        let before = all.last().map_or(0, |m| m.sequence);
        all.push(message(tc, i, before));
    }
    all
}

/// The wire, written by hand: a page of another version or a wrong one.
struct Raw {
    events: Vec<u8>,
    steps: Vec<u64>,
    features: Vec<u32>,
    payloads: Vec<Vec<u8>>,
    extra: Vec<u64>,
}

impl Raw {
    fn of(messages: &[Message]) -> Self {
        let mut before = 0;
        Self {
            events: messages.iter().flat_map(|m| *m.event.as_bytes()).collect(),
            steps: messages
                .iter()
                .map(|m| m.sequence - std::mem::replace(&mut before, m.sequence))
                .collect(),
            features: messages.iter().map(|m| m.feature.to_tag()).collect(),
            payloads: messages.iter().map(|m| m.payload.clone()).collect(),
            extra: vec![],
        }
    }

    fn plain(&self) -> Vec<u8> {
        let mut e = Encoder::new(Vec::new());
        let len = |n: usize| u64::try_from(n).unwrap();
        e.map(4 + len(self.extra.len())).unwrap();
        e.u8(0).unwrap().bytes(&self.events).unwrap();
        e.u8(1).unwrap().array(len(self.steps.len())).unwrap();
        for &s in &self.steps {
            e.u64(s).unwrap();
        }
        e.u8(2).unwrap().array(len(self.features.len())).unwrap();
        for &f in &self.features {
            e.u32(f).unwrap();
        }
        e.u8(3).unwrap().array(len(self.payloads.len())).unwrap();
        for p in &self.payloads {
            e.bytes(p).unwrap();
        }
        for &key in &self.extra {
            e.u64(key).unwrap().str("from a later version").unwrap();
        }
        e.into_writer()
    }

    fn read(&self) -> Result<Vec<Message>, PageError> {
        unpack(&compress_to_vec(&self.plain(), 6))
    }
}

fn damaged<T>(answer: Result<T, PageError>) -> bool {
    matches!(answer, Err(PageError::Damaged(_)))
}

#[hegel::test]
fn a_page_gives_back_every_message_byte_for_byte(tc: TestCase) {
    let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
    let messages = messages(&tc, n);
    let packed = pack(&messages).unwrap();
    assert_eq!(unpack(&packed).as_ref(), Ok(&messages));
    // The wire is fixed: what is written by hand reads the same.
    assert_eq!(Raw::of(&messages).read(), Ok(messages));
}

#[hegel::test]
fn one_wrong_message_makes_the_whole_page_damaged(tc: TestCase) {
    let n = tc.draw(gs::integers::<usize>().min_value(2).max_value(12));
    let messages = messages(&tc, n);
    let at = tc.draw(gs::integers::<usize>().max_value(n - 1));
    let other = (at + tc.draw(gs::integers::<usize>().min_value(1).max_value(n - 1))) % n;
    let mut raw = Raw::of(&messages);
    match tc.draw(gs::integers::<u8>().max_value(8)) {
        0 => {
            let same = *messages[other].event.as_bytes();
            raw.events[16 * at..16 * (at + 1)].copy_from_slice(&same);
        }
        1 => raw.steps[at] = 0,
        2 => raw.steps[at] = u64::MAX,
        3 => raw.steps[at] = 1 << 63,
        4 => raw.features[at] = FeatureLabel::Page.to_tag(),
        5 => drop(raw.events.pop()),
        6 => drop(raw.steps.pop()),
        7 => drop(raw.features.pop()),
        _ => drop(raw.payloads.pop()),
    }
    assert!(damaged(raw.read()));
}

#[hegel::test]
fn the_author_cannot_pack_a_page_that_nobody_can_read(tc: TestCase) {
    let n = tc.draw(gs::integers::<usize>().min_value(2).max_value(12));
    let mut messages = messages(&tc, n);
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => messages.swap(0, n - 1),
        1 => messages[n - 1].event = messages[0].event,
        2 => messages[0].feature = FeatureLabel::Page,
        _ => messages.clear(),
    }
    assert!(damaged(pack(&messages)));
}

#[hegel::test]
fn a_key_that_must_be_understood_waits_for_an_update(tc: TestCase) {
    let messages = messages(&tc, 2);
    let mut raw = Raw::of(&messages);
    raw.extra = vec![tc.draw(gs::integers::<u64>().min_value(4).max_value(60))];
    let expected = if raw.extra[0] < 32 {
        Err(PageError::Newer)
    } else {
        Ok(messages)
    };
    assert_eq!(raw.read(), expected);
}

#[hegel::test]
fn cut_or_foreign_bytes_are_damaged(tc: TestCase) {
    let messages = messages(&tc, 3);
    let packed = pack(&messages).unwrap();
    let cut = tc.draw(gs::integers::<usize>().max_value(packed.len() - 1));
    assert!(damaged(unpack(&packed[..cut])));
    let mut plain = Raw::of(&messages).plain();
    plain.push(0);
    assert!(damaged(unpack(&compress_to_vec(&plain, 6))));
}

/// Larger than this version allows is from a newer one, not damaged.
#[hegel::test(test_cases = 3)]
fn the_limits_are_inclusive_and_beyond_them_is_newer(tc: TestCase) {
    let mut full = messages(&tc, MAX_MESSAGES);
    assert_eq!(unpack(&pack(&full).unwrap()).as_ref(), Ok(&full));
    let before = full.last().unwrap().sequence;
    let one_more = message(&tc, MAX_MESSAGES, before);
    full.push(one_more);
    assert_eq!(pack(&full), Err(PageError::Newer));
    assert_eq!(Raw::of(&full).read(), Err(PageError::Newer));

    let mut large = messages(&tc, 1);
    large[0].payload = vec![0; MAX_UNPACKED / 2];
    let rest = MAX_UNPACKED - Raw::of(&large).plain().len();
    large[0].payload.resize(MAX_UNPACKED / 2 + rest, 0);
    assert_eq!(Raw::of(&large).plain().len(), MAX_UNPACKED);
    assert_eq!(unpack(&pack(&large).unwrap()).as_ref(), Ok(&large));
    large[0].payload.push(0);
    assert_eq!(pack(&large), Err(PageError::Newer));
}
