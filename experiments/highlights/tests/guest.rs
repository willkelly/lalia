//! Run the actual sandbox including the compiler. No profile or app required.
use hegel::{TestCase, generators as gs};
use lalia_highlight_desktop::{Worker, spawn};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const FRIENDS: &str = include_str!("../friends.wat");
const LIST: &[u8] = include_bytes!("../reducing-list.wat");
const PANE: &[u8] =
    b"\x8b\x64home\x19\x01\x40\x18\xf0\x19\x03\xe8\xf4\x88\x00\x01\x02\x03\x08\x09\x0a\x0b";
const TAIL: &[u8] = b"\x00\x40\x81\x82\x04\xf6\xf6"; // All records.
const AUTHOR_AND_FORMAT: &[u8] = b"\x01\xf5\x80\x03";
const TEA: &[u8] = b"\x82\x03\x81\x84\x01\x44\x63Tea\x01\xf5";
const EMPTY: &[u8] = b"\x83\x81\x98\x01\x81\x87\x03\x01\x68Add item\xf5\x01\x00\x80\x40\xf6";

// Return the single-character text inside the first record's data bytes.
const DRAW: &str = r#"(component
  (core module $guest
    (memory (export "memory") 10)
    (data (i32.const 8) "\83\81\81\81\82\00\61?\40\f6")
    (func (export "release") (param i32)
      (i32.store8 (i32.const 15) (i32.const 0)))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 32)
    (data (i32.const 20) "\1c\00\00\00\03\00\00\00\82\80\80")
    (func (export "reduce") (param i32 i32) (result i32) i32.const 20)
    (func (export "draw") (param $p i32) (param $n i32) (result i32)
      (if (i32.eqz (i32.load8_u (i32.const 15))) (then unreachable))
      (i32.store8 (i32.const 15) (i32.load8_u offset=31 (local.get $p)))
      (i32.store (i32.const 0) (i32.const 8))
      (i32.store (i32.const 4) (i32.const 10))
      (i32.const 0)))
  (core instance $i (instantiate $guest))
  (func (export "reduce") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "reduce")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc"))))
  (func (export "draw") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "draw")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc"))
      (post-return (core func $i "release")))))"#;

fn executable() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_lalia-highlight-worker"))
}

fn until() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn filter(w: &mut Worker, text: &str, flags: u8) -> u8 {
    w.filter(text.to_owned(), flags & 1 != 0, flags & 2 != 0, until())
        .unwrap()
}

#[test]
fn fresh_instance_per_call() {
    let mut w = Worker::start(executable(), FRIENDS.as_bytes()).unwrap();
    assert_eq!(filter(&mut w, "🎦 film", 0), 3);
    assert_eq!(w.reduce(TEA.to_vec(), until()).unwrap(), [0x82, 0x80, 0x80]);
    assert_eq!(filter(&mut w, "", 3), 0);
    for n in [23, 24, 255, 256, 65535, 65536] {
        assert_eq!(filter(&mut w, &("x".repeat(n - 4) + "film"), 1), 3);
    }
    for n in [262_138, 262_139, 262_140] {
        let text = "x".repeat(n - 2) + "é";
        let reply = w.filter(text, true, false, until()).map_err(|e| e.kind());
        let expected = (n <= 262_139).then_some(0).ok_or(ErrorKind::InvalidInput);
        assert_eq!(reply, expected);
    }
}

#[test]
fn both_questions_are_required_and_guests_ignore_later_fields() {
    for name in ["draw", "reduce"] {
        let missing = DRAW.replace(
            &format!("(export \"{name}\") (param \"request\""),
            "(export \"other\") (param \"request\"",
        );
        assert!(Worker::start(executable(), missing.as_bytes()).is_err());
    }
    let mut w = Worker::start(executable(), DRAW.as_bytes()).unwrap();
    for extra in [false, true] {
        let mut request = [PANE, b"\x81\x88\x01\x07\x00\x42\x61A", AUTHOR_AND_FORMAT].concat();
        if extra {
            request[0] += 1;
            request[PANE.len() + 1] += 1;
            request[PANE.len() + 7] = b'B';
            request.extend([0x82, 1, 2]);
        }
        request.extend(TAIL);
        if extra {
            request.push(0xf6);
        }
        let expected = if extra { b'B' } else { b'A' };
        assert_eq!(
            w.draw(request, until()).unwrap(),
            [0x83, 0x81, 0x81, 0x81, 0x82, 0, 0x61, expected, 0x40, 0xf6]
        );
    }
    // An ordinary text drawing is invalid beside a message.
    let bad = w.filter("private".into(), false, false, until());
    assert_eq!(bad.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    let mut w = Worker::start(executable(), LIST).unwrap();
    assert!(w.reduce(vec![], until()).is_err());
    assert!(w.reduce(vec![0; 524_289], until()).is_err());
    assert_eq!(
        w.reduce(b"\x82\x03\x81\x84\x02\x41\xf6\x01\xf4".to_vec(), until())
            .unwrap(),
        [0x82, 0x80, 0x80]
    );
    // No sources on the probe. Its null effect selects All.
    let probe = [PANE, b"\x80\x00\x40\x80\xf6"].concat();
    assert_eq!(w.draw(probe, until()).unwrap(), EMPTY);
    let empty = [PANE, &[0x80], TAIL].concat();
    assert_eq!(w.draw(empty, until()).unwrap(), EMPTY);
}

#[test]
fn reduce_every_arrival_order_and_batch_boundary() {
    let mut worker = Worker::start(executable(), LIST).unwrap();
    let mut reduce = |ops: &[(usize, [u8; 2])]| {
        // Also exercise future fields on both the request and each input.
        let mut request = b"\x83\x03\x98".to_vec();
        request.push(u8::try_from(ops.len() + 1).unwrap());
        request.extend(b"\x85\x01\x44\x63Tea\x01\xf5\x80");
        for (_, [kind, value]) in ops {
            request.extend([0x85, *kind, 0x41, *value, 2, 0xf4, 0xf6]);
        }
        request.push(0xf4);
        let reply = worker.reduce(request, until()).unwrap();
        let [0x82, keep @ .., 0x80] = reply.as_slice() else {
            panic!("expected [keep, []], got {reply:?}");
        };
        match keep {
            [0x81, 0x82, 0, 0xf5] => None,
            [0x82, 0x82, 0, show, 0x82, 0x1a, 0, 0, 0, i, child] => {
                assert_eq!(show, child);
                assert!(matches!(show, 0xf4 | 0xf5));
                Some((ops[usize::from(*i) - 1], *show == 0xf5))
            }
            _ => panic!("bad survivors {reply:?}"),
        }
    };
    let set = [2, 0xf5];
    let clear = [2, 0xf4];
    let remove = [3, 0xf6];
    for changes in [
        [set, clear, [3, 0xf5], [2, 0xf6]],
        [remove, set, remove, clear],
    ] {
        for order in 0..24 {
            let mut left: Vec<_> = changes.into_iter().enumerate().collect();
            let mut order = order;
            let arrival: Vec<_> = (1..=4)
                .rev()
                .map(|n| {
                    let i = order % n;
                    order /= n;
                    left.remove(i)
                })
                .collect();
            for cuts in 0..8 {
                let mut batch = vec![];
                for (i, op) in arrival.iter().enumerate() {
                    batch.push(*op);
                    if i == 3 || cuts & (1 << i) != 0 {
                        batch.sort();
                        let result = reduce(&batch);
                        let full = arrival[..=i]
                            .iter()
                            .copied()
                            .filter(|&(_, v)| v == set || v == clear || v == remove)
                            .max_by_key(|&(id, v)| (v == remove, id))
                            .map(|op| (op, op.1 != remove));
                        assert_eq!(result, full, "{arrival:?} cuts={cuts} after {i}");
                        batch = result.map(|(op, _)| op).into_iter().collect();
                    }
                }
            }
        }
    }
    let long: Vec<_> = (1..=254).map(|i| (i, set)).collect();
    assert_eq!(reduce(&long), Some(((254, set), true)));
}

#[test]
fn drawing_turns_have_separate_bounds_in_each_direction() {
    // Lift the same variable-length result through both exports.
    let source = DRAW.replace("(core func $i \"reduce\")", "(core func $i \"draw\")");
    let guest = |len: &str| {
        let bytes = source.replace("(i32.const 10)", len);
        Worker::start(executable(), bytes.as_bytes()).unwrap()
    };
    for size in [65_535, 65_536] {
        let mut w = guest(&format!("(i32.const {size})"));
        for call in [Worker::draw, Worker::reduce] {
            for n in [0, 524_289] {
                let error = call(&mut w, vec![0; n], until()).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::InvalidInput);
            }
            for n in [1, 524_287, 524_288] {
                assert_eq!(call(&mut w, vec![0; n], until()).unwrap().len(), size);
            }
        }
    }
    for len in ["(i32.const 0)", "(i32.const 65537)", "(unreachable)"] {
        for call in [Worker::draw, Worker::reduce] {
            let mut w = guest(len);
            let error = call(&mut w, vec![0; 24], until()).unwrap_err();
            assert_ne!(error.kind(), ErrorKind::TimedOut, "{len}");
            let next = w.draw(vec![0; 24], until()).unwrap_err();
            assert_eq!(next.kind(), ErrorKind::BrokenPipe);
        }
    }
}

#[test]
fn list_folds_by_target_across_future_fields() {
    let mut w = Worker::start(executable(), LIST).unwrap();
    let mut request = PANE.to_vec();
    request[0] += 1;
    request.push(0x80);
    let mut turn = |ops: &[u8]| {
        request[PANE.len()] += 1;
        request.extend(ops);
        let data = [request.as_slice(), TAIL, &[0xf6]].concat();
        w.draw(data, until()).unwrap()
    };
    let mut expected = EMPTY[..EMPTY.len() - 2].to_vec();
    expected[3] = 2;
    let item = b"\x82\x87\x02\x1a\0\0\0\x14\x63Tea\xf5\x02\x1a\0\0\0\x0a";
    let button = b"\x88\x01\x1a\0\0\0\x15\x66Remove\xf5\x03\x1a\0\0\0\x0a\x41\xf6\x80";
    let shown = |checked| [expected.as_slice(), item, &[checked], button, b"\x40\xf6"].concat();
    let add = |id| {
        let mut record = vec![0x89, id, 1, 0, 0x44];
        record.extend(b"\x63Tea");
        record.extend(AUTHOR_AND_FORMAT);
        record.extend([0x82, 1, 2]);
        record
    };
    let change = |id, kind, target, value| {
        let mut record = vec![0x88, id, kind, target, 0x41, value];
        record.extend(AUTHOR_AND_FORMAT);
        record
    };
    assert_eq!(turn(&add(10)), shown(0xf4));
    assert_eq!(turn(&change(11, 2, 10, 0xf5)), shown(0xf5));
    // A Set on a Set and values of the wrong type have no effect.
    assert_eq!(turn(&change(15, 2, 11, 0xf4)), shown(0xf5));
    assert_eq!(turn(&change(16, 2, 10, 0xf6)), shown(0xf5));
    assert_eq!(turn(&change(17, 3, 10, 0xf5)), shown(0xf5));
    assert_eq!(turn(&change(12, 2, 10, 0xf4)), shown(0xf4));
    let tea = shown(0xf4);
    assert_eq!(turn(&change(13, 3, 10, 0xf6)), EMPTY);
    assert_eq!(turn(&change(14, 2, 10, 0xf5)), EMPTY);
    // A late earlier Add shifts Tea to a new storage position. Neither
    // key nor target may change, even when the text is identical.
    let moved = [PANE, &[0x82], &add(19), &add(10), TAIL].concat();
    let after = w.draw(moved, until()).unwrap();
    assert_eq!(after[3], 3);
    assert!(after.ends_with(&tea[expected.len()..]), "Tea moved");
}

#[test]
fn full_list_turn() {
    let mut w = Worker::start(executable(), LIST).unwrap();
    // 63 Adds then 193 Sets on the last item. The reply includes 23
    // fixed bytes and 43 per item besides the text. Pad the request
    // with future fields up to the pipe limit.
    let mut request = PANE.to_vec();
    request[0] += 1;
    request.extend([0x99, 1, 0]);
    for id in 1..=256_u16 {
        if id == 63 {
            // Even with one spare row, a full-size Add would not fit.
            let mut partial = [request.as_slice(), TAIL, &[0xf6]].concat();
            partial[PANE.len() + 1..PANE.len() + 3].copy_from_slice(&62_u16.to_be_bytes());
            let reply = w.draw(partial, until()).unwrap();
            assert_eq!(reply[3], 63);
            assert_eq!(reply[17], 0xf4);
        }
        request.extend([if id <= 63 { 0x88 } else { 0x89 }, 0x19]);
        request.extend(id.to_be_bytes());
        if id <= 63 {
            let n: u16 = if id == 63 { 308 } else { 1008 };
            request.extend([1, 0, 0x59]);
            request.extend((n + 3).to_be_bytes());
            request.push(0x79);
            request.extend(n.to_be_bytes());
            request.resize(request.len() + usize::from(n), b'x');
            request.extend(AUTHOR_AND_FORMAT);
        } else {
            request.extend([2, 0x18, 63, 0x41, 0xf5]);
            request.extend(AUTHOR_AND_FORMAT);
            request.extend([0x79, 4, 0]);
            request.resize(request.len() + 1024, b'x');
        }
    }
    request.extend(TAIL);
    request.push(0x5a);
    let extra = 524_288 - request.len() - 4;
    request.extend(u32::try_from(extra).unwrap().to_be_bytes());
    request.resize(524_288, 0);
    let start = Instant::now();
    let reply = w.draw(request, start + Duration::from_secs(5)).unwrap();
    eprintln!("512 KiB in, 64 KiB out: {:?}", start.elapsed());
    assert_eq!(reply.len(), 65_536);
    assert_eq!(&reply[..4], &[0x83, 0x81, 0x98, 64]);
    assert_eq!(reply[17], 0xf4);
    assert_eq!(reply[reply.len() - 27], 0xf5);
    assert!(reply.ends_with(&[0x40, 0xf6]));
    // One field and 64 independent Adds exceed the row limit.
    let mut many = [PANE, &[0x98, 64]].concat();
    for id in 1..=64 {
        many.extend([0x88, 0x18, id, 1, 0, 0x42, 0x61, b'x']);
        many.extend(AUTHOR_AND_FORMAT);
    }
    many.extend(TAIL);
    let full = w.draw(many, until()).unwrap();
    assert_eq!(
        full,
        [
            vec![0x83, 0x81, 0x98, 65],
            [0x81, 0x82, 0, 0x60].repeat(65),
            vec![0x40, 0xf6]
        ]
        .concat()
    );
}

#[test]
fn expired_call_cannot_return_advice() {
    let mut w = Worker::start(executable(), FRIENDS.as_bytes()).unwrap();
    let error = w
        .filter("film".into(), false, false, Instant::now())
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    let next = w.filter(String::new(), false, false, until()).unwrap_err();
    assert_eq!(next.kind(), std::io::ErrorKind::BrokenPipe);
    let mut pane = Worker::start(executable(), LIST).unwrap();
    let late = pane.reduce(TEA.to_vec(), Instant::now()).unwrap_err();
    assert_eq!(late.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(
        pane.reduce(TEA.to_vec(), until()).unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
    let mut fresh = Worker::start(executable(), LIST).unwrap();
    assert_eq!(
        fresh.reduce(TEA.to_vec(), until()).unwrap(),
        [0x82, 0x81, 0x82, 0, 0xf5, 0x80]
    );
    let trap = DRAW.replace("(result i32) i32.const 20)", "(result i32) unreachable)");
    let mut faulty = Worker::start(executable(), trap.as_bytes()).unwrap();
    assert!(faulty.reduce(TEA.to_vec(), until()).is_err());
    assert_eq!(
        faulty
            .draw([PANE, &[0x80], TAIL].concat(), until())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::BrokenPipe
    );
}

#[cfg(windows)]
#[test]
fn windows_worker_refuses_a_normal_process_token() {
    use std::process::{Command, Stdio};
    let mut child = Command::new(executable())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let size = u32::try_from(FRIENDS.len()).unwrap().to_le_bytes();
    // The worker may refuse before the parent has written the component.
    if let Err(error) = input
        .write_all(&size)
        .and_then(|()| input.write_all(FRIENDS.as_bytes()))
    {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    drop(input);
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
}

#[test]
fn maximum_component_compiles_and_answers() {
    assert_eq!(
        Worker::start(executable(), &[]).err().unwrap().kind(),
        std::io::ErrorKind::InvalidInput
    );
    let mut bytes = FRIENDS.as_bytes().to_vec();
    for n in [(1 << 20) - 1, 1 << 20] {
        bytes.resize(n, b' ');
        let mut worker = Worker::start(executable(), &bytes).unwrap();
        assert_eq!(filter(&mut worker, "film", 0), 3);
    }
    bytes.push(b' ');
    assert_eq!(
        Worker::start(executable(), &bytes).err().unwrap().kind(),
        std::io::ErrorKind::InvalidInput
    );
}

#[test]
fn mention_and_reply_are_separate_facts() {
    // Check the complete request, including place, supported leaves, empty
    // state and sources. The guest marks only the specified event.
    for expected in 0..=3 {
        let prefix = u64::from_le_bytes([0x8b, 0x60, 0, 0, 0, 0xf4, 0x81, 4]);
        let names = 0xf4 + (expected & 1);
        let answers = 0xf4 + (expected >> 1);
        let event = u64::from_le_bytes([0x80, 1, 0x40, 0x80, 0x83, 0x60, names, answers]);
        let guest = FRIENDS.replace(
            "(local.set $head",
            &format!(
                r#"(if (i32.ne (local.get $n) (i32.const 16)) (then unreachable))
                   (if (i32.and
                      (i64.eq (i64.load (local.get $p)) (i64.const {prefix}))
                      (i64.eq (i64.load offset=8 (local.get $p)) (i64.const {event})))
                    (then (return (i32.const 8))))
                   (local.set $head"#
            ),
        );
        let mut w = Worker::start(executable(), guest.as_bytes()).unwrap();
        for flags in 0..=3 {
            assert_eq!(
                filter(&mut w, "", flags),
                if flags == expected { 3 } else { 0 }
            );
        }
    }
}

#[test]
fn invalid_requests_close_the_stream_without_a_reply() {
    for input in [
        vec![0; 4],
        vec![0, 0],
        vec![2, 0, 0, 0, 1],
        vec![1, 0, 8, 0],
        vec![0, 0, 0, 0x40],
        vec![1, 0, 8, 0x40],
        vec![2, 0, 0, 0x40, 1],
        vec![1, 0, 0, 0x80, 1],
    ] {
        let (_process, mut send, mut receive) = spawn(executable()).unwrap();
        let mut ack = [0];
        receive.read_exact(&mut ack).unwrap();
        assert_eq!(ack, *b"A");
        send.write_all(&u32::try_from(DRAW.len()).unwrap().to_le_bytes())
            .unwrap();
        send.write_all(DRAW.as_bytes()).unwrap();
        let mut result = [0];
        receive.read_exact(&mut result).unwrap();
        assert_eq!(result, [b'S']);
        send.write_all(&input).unwrap();
        drop(send);
        assert_eq!(receive.read(&mut result).unwrap(), 0);
    }
}

#[hegel::test(test_cases = 25)]
fn phrase_matches_utf8_substrings(tc: TestCase) {
    let mut w = Worker::start(executable(), FRIENDS.as_bytes()).unwrap();
    let draw = |n| tc.draw(gs::integers::<usize>().max_value(n - 1));
    for _ in 0..1 + draw(12) {
        let parts = ["", "f", "fil", "m", "film", "🎦", "i", "lm", "\0", "Film"];
        let text: String = (0..draw(18)).map(|_| parts[draw(parts.len())]).collect();
        let flags = tc.draw(gs::integers::<u8>().max_value(3));
        assert_eq!(
            filter(&mut w, &text, flags),
            if text.contains("film") { 3 } else { 0 }
        );
    }
}

#[test]
fn faults_do_not_return_advice() {
    for code in [
        "unreachable",
        "(loop (br 0))",
        "(drop (memory.grow (i32.const 124)))",
    ] {
        let guest = FRIENDS.replace("(block $done", &format!("{code} (block $done"));
        let mut w = Worker::start(executable(), guest.as_bytes()).unwrap();
        assert!(
            w.filter(String::new(), false, false, until()).is_err(),
            "{code}"
        );
        assert_eq!(
            w.reduce(TEA.to_vec(), until()).unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
    }
    for code in [
        "(i32.store8 (i32.const 33) (i32.const 5))", // unsupported leaf
        "(i32.store8 (i32.const 34) (i32.const 0x80))", // wrong state type
        "(i32.store8 (i32.const 35) (i32.const 1))", // effect alongside mark
        "(i32.store8 (i32.const 12) (i32.const 9))", // trailing byte
    ] {
        let guest = FRIENDS.replace("(block $done", &format!("{code} (block $done"));
        let mut w = Worker::start(executable(), guest.as_bytes()).unwrap();
        let reply = w.filter("film".into(), false, false, until());
        assert_eq!(reply.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    }
}

#[test]
fn invalid_or_importing_component_never_gets_a_post() {
    for guest in [
        String::from("invalid"),
        String::from("(component)"),
        FRIENDS.replace("(component", "(component (import \"clock\" (func))"),
    ] {
        assert!(Worker::start(executable(), guest.as_bytes()).is_err());
    }
}
