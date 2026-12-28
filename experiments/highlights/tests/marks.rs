//! Local simulation of marks.md. Times are host milliseconds since arrival.
use hegel::{TestCase, generators as gs};
use std::collections::VecDeque;
use std::rc::Rc;

type Handle = Rc<()>;
type Source = (u64, &'static str);
type Range = (usize, usize);

enum State {
    Plain,
    Asked(Handle, Source),
    Shown(Source, Vec<Range>),
    Stale,
    Replaced,
    Gone,
    Edited,
    Deleted,
    Closed,
}
use self::State::*;

enum Event {
    Ask,
    Reply(Handle, Result<Vec<Range>, ()>), // empty = decline, error = fault
    Expire(Handle),
    Evict,
    Replace,
    WorkerGone,
    Edit(&'static str),
    Delete,
    Close,
}
use self::Event::*;

fn valid(text: &str, ranges: &[Range]) -> bool {
    let mut end = 0;
    (1..=16).contains(&ranges.len())
        && ranges.iter().all(|&(a, b)| {
            let ok = end <= a && a < b && text.get(a..b).is_some();
            end = b;
            ok
        })
}

struct Post {
    source: Source,
    state: State,
}

impl Post {
    fn new(text: &'static str) -> Self {
        Self {
            source: (0, text),
            state: Plain,
        }
    }

    fn question(&self) -> Option<Handle> {
        match &self.state {
            Asked(q, _) => Some(q.clone()),
            _ => None,
        }
    }

    fn view(&self) -> Option<(&str, &[Range])> {
        let marks = match &self.state {
            Deleted | Closed => return None,
            Shown(source, ranges) if *source == self.source => ranges.as_slice(),
            _ => &[],
        };
        Some((self.source.1, marks))
    }

    fn apply(&mut self, event: Event, age: u64) {
        self.state = match (&self.state, event) {
            (_, Close) | (Closed, _) => Closed,
            (_, Delete) | (Deleted, _) => Deleted,
            (_, Edit(text)) => {
                self.source = (self.source.0 + 1, text);
                Edited
            }
            (_, WorkerGone) => Gone,
            (Gone | Edited, Replace) => return,
            (_, Replace) => Replaced,
            (Asked(..) | Shown(..), Evict) => Plain,
            (Plain, Ask) if age < 50 => Asked(Rc::new(()), self.source),
            (Asked(q, _), Expire(id)) if Rc::ptr_eq(q, &id) && age >= 50 => Stale,
            (Asked(q, source), Reply(id, result))
                if Rc::ptr_eq(q, &id) && age < 50 && *source == self.source =>
            {
                match result {
                    Ok(ranges) if valid(source.1, &ranges) => Shown(*source, ranges),
                    _ => Stale,
                }
            }
            _ => return,
        };
    }
}

// Native arrivals outlive the FIFO. Completing a question keeps its place.
#[derive(Default)]
struct Host {
    posts: Vec<Post>,
    fifo: VecDeque<usize>,
}

impl Host {
    fn send(&mut self, i: usize, event: Event, age: u64) {
        self.posts[i].apply(event, age);
        if !matches!(self.posts[i].state, Asked(..) | Shown(..)) {
            self.fifo.retain(|&j| j != i);
        } else if !self.fifo.contains(&i) {
            self.fifo.push_back(i);
            if self.fifo.len() > 64 {
                let oldest = self.fifo.pop_front().unwrap();
                self.posts[oldest].apply(Evict, age);
            }
        }
    }
}

const TEXT: &str = "a🎦éabcdefghijklmnop";
const GOOD: &[Range] = &[(0, 1), (1, 5)];

fn good(id: &Handle) -> Event {
    Reply(id.clone(), Ok(GOOD.to_vec()))
}

fn asked() -> (Post, Handle) {
    let mut post = Post::new(TEXT);
    post.apply(Ask, 0);
    let id = post.question().unwrap();
    (post, id)
}

// Literal transcription, independent of the event handler. Paths reach
// each row from P. Columns are in marks.md order.
const ROWS: &[(u8, &[u8; 11], &[u8])] = &[
    (b'P', b"APPPPPRWEDC", &[]),
    (b'A', b"ASTATPRWEDC", &[0]),
    (b'S', b"SSSSSPRWEDC", &[0, 1]),
    (b'T', b"TTTTTTRWEDC", &[0, 2]),
    (b'R', b"RRRRRRRWEDC", &[6]),
    (b'W', b"WWWWWWWWEDC", &[7]),
    (b'E', b"EEEEEEEWEDC", &[8]),
    (b'D', b"DDDDDDDDDDC", &[9]),
    (b'C', b"CCCCCCCCCCC", &[10]),
];

fn history(actions: &[u8]) {
    let mut post = Post::new(TEXT);
    let mut expected = b'P';
    let mut text = TEXT;
    let mut last = Rc::new(());
    let mut old = Rc::new(());
    let mut age = 0;
    for &action in actions {
        let (column, event) = match action {
            0 if age >= 50 => (3, Ask),
            0 => (0, Ask),
            1 => (if age < 50 { 1 } else { 3 }, good(&last)),
            2 => (if age < 50 { 2 } else { 3 }, Reply(last.clone(), Err(()))),
            3 => (3, good(&old)),
            4 => {
                age = 50;
                (4, Expire(last.clone()))
            }
            5 => (5, Evict),
            6 => (6, Replace),
            7 => (7, WorkerGone),
            8 => {
                text = if text == TEXT { "edited" } else { TEXT };
                (8, Edit(text))
            }
            9 => (9, Delete),
            10 => (10, Close),
            11 => {
                age = 50;
                (3, good(&last))
            }
            12 => (3, Expire(old.clone())),
            _ => {
                // A separate eligible arrival, even if its bytes are identical.
                post = Post::new(TEXT);
                text = TEXT;
                expected = b'P';
                age = 0;
                (0, Ask)
            }
        };
        let (_, row, _) = ROWS.iter().find(|r| r.0 == expected).unwrap();
        let next = row[column];
        post.apply(event, age);
        let actual = match post.state {
            Plain => b'P',
            Asked(..) => b'A',
            Shown(..) => b'S',
            Stale => b'T',
            Replaced => b'R',
            Gone => b'W',
            Edited => b'E',
            Deleted => b'D',
            Closed => b'C',
        };
        assert_eq!(
            actual,
            next,
            "from {} on {action} in {actions:?}",
            char::from(expected)
        );
        if next == b'A' {
            let id = post.question().unwrap();
            assert_eq!(Rc::ptr_eq(&id, &last), expected == b'A');
            if expected != b'A' {
                old = std::mem::replace(&mut last, id);
            }
        } else {
            assert!(post.question().is_none());
        }
        let marks = if next == b'S' { GOOD } else { &[] };
        let visible = !matches!(next, b'D' | b'C');
        assert_eq!(post.view(), visible.then_some((text, marks)));
        expected = next;
    }
}

#[test]
fn every_cell() {
    for &(_, _, path) in ROWS {
        for action in 0..=11 {
            history(&[path, &[action]].concat());
        }
    }
}

#[hegel::test(test_cases = 100)]
fn drawn_histories(tc: TestCase) {
    let actions = tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(13))
            .min_size(1)
            .max_size(64),
    );
    history(&actions);
}

#[test]
fn exact_source_even_after_edit_back() {
    let (mut post, id) = asked();
    // Simulate a native update ahead of delivery of its invalidation.
    let unchanged_question = |changed| {
        let (mut post, id) = asked();
        post.source = changed;
        post.apply(good(&id), 1);
        post.question().is_some_and(|q| Rc::ptr_eq(&q, &id))
            && post.view() == Some((changed.1, &[][..]))
    };
    assert!(unchanged_question((0, "b🎦éabcdefghijklmnop")));
    assert!(unchanged_question((2, TEXT)));
    for prefix in [&[0][..], &[0, 1][..]] {
        history(&[prefix, &[8, 8, 0, 1]].concat());
    }
    post.apply(good(&id), 1);
    post.source = (2, TEXT);
    assert_eq!(post.view(), Some((TEXT, &[][..])), "painted old revision");
    post.source = (0, "b🎦éabcdefghijklmnop");
    let plain = Some((post.source.1, &[][..]));
    assert_eq!(post.view(), plain, "painted old text");
}

#[test]
fn invalidation_and_duplicates() {
    for ranges in [vec![(1, 5)], vec![(0, 1), (5, 7)]] {
        let (mut post, id) = asked();
        post.apply(Reply(id.clone(), Ok(ranges.clone())), 1);
        let shown = Some((TEXT, ranges.as_slice()));
        assert_eq!(post.view(), shown, "valid ranges");
        post.apply(good(&id), 2);
        assert_eq!(post.view(), shown, "second answer");
    }
    for event in [Replace, WorkerGone, Edit(TEXT)] {
        let (mut post, id) = asked();
        post.apply(good(&id), 1);
        post.apply(Reply(id.clone(), Err(())), 2);
        assert_eq!(post.view(), Some((TEXT, GOOD)));
        post.apply(event, 3);
        post.apply(good(&id), 4);
        assert_eq!(
            post.view(),
            Some((TEXT, &[][..])),
            "retained invalid decoration"
        );
    }
    history(&[0, 6, 13, 3, 1, 10, 13, 3, 1]);
}

#[test]
fn expiry_is_a_host_event() {
    let (mut post, id) = asked();
    post.apply(Expire(id.clone()), 49);
    post.apply(good(&id), 50);
    assert!(post.question().is_some(), "accepted late reply");
    post.apply(Expire(id), 50);
    assert!(matches!(post.state, Stale), "host expiry left work");
    history(&[0, 4, 0, 1]);
}

#[test]
fn reject_whole_answer() {
    let rejected = |ranges| {
        let (mut post, id) = asked();
        post.apply(Reply(id, Ok(ranges)), 1);
        matches!(post.state, Stale) && post.view() == Some((TEXT, &[][..]))
    };
    assert!(rejected(vec![]));
    assert!(rejected(vec![(0, 1), (1, 1)]));
    assert!(rejected(vec![(5, 1)]));
    assert!(rejected(vec![(0, 1), (2, 5)]));
    assert!(rejected(vec![(0, 1), (1, 4)]));
    assert!(rejected(vec![(0, 1), (5, usize::MAX)]));
    assert!(rejected(vec![(0, 5), (1, 7)]));
    assert!(rejected(vec![(5, 7), (0, 1)]));
    let (mut post, id) = asked();
    let full: Vec<_> = (7..TEXT.len()).map(|i| (i, i + 1)).collect();
    let seventeen = std::iter::once((5, 7))
        .chain(full.iter().copied())
        .collect();
    assert!(rejected(seventeen));
    post.apply(Reply(id, Ok(full.clone())), 49);
    assert_eq!(post.view(), Some((TEXT, full.as_slice())));
}

#[test]
fn mixed_fifo_and_reuse() {
    let mut host = Host::default();
    for i in 0..64 {
        host.posts.push(Post::new(TEXT));
        host.send(i, Ask, 0);
    }
    let first = host.posts[0].question().unwrap();
    let second = host.posts[1].question().unwrap();
    host.send(1, good(&second), 1);
    host.send(0, Ask, 2);
    host.posts.push(Post::new(TEXT));
    host.send(64, Ask, 3);
    assert_eq!(host.fifo.len(), 64, "combined resident limit");
    assert!(
        matches!(host.posts[0].state, Plain),
        "oldest question survived"
    );
    assert_eq!(host.posts[1].view(), Some((TEXT, GOOD)));
    assert!(host.posts[2..].iter().all(|p| p.question().is_some()));
    host.send(0, Ask, 49);
    assert_eq!(
        host.posts[1].view(),
        Some((TEXT, &[][..])),
        "oldest mark survived"
    );
    let fresh = host.posts[0].question().unwrap();
    assert!(!Rc::ptr_eq(&first, &fresh));
    host.send(0, good(&first), 49);
    assert!(
        host.posts[0].question().is_some(),
        "superseded reply consumed fresh work"
    );
    host.send(0, Expire(first), 50);
    assert!(
        host.posts[0].question().is_some(),
        "expired superseded handle"
    );
    host.send(0, good(&fresh), 50);
    assert!(
        host.posts[0].question().is_some(),
        "restarted original budget"
    );
    host.send(0, Expire(fresh), 50);
    host.send(1, Ask, 50);
    assert_eq!(host.fifo.len(), 63);
    assert!(host.posts.iter().all(|p| p.view() == Some((TEXT, &[][..]))));
}
