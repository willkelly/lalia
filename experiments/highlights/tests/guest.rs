//! Run the actual sandbox including the compiler. No profile or app required.
use hegel::{TestCase, generators as gs};
use lalia_highlight_desktop::{Worker, spawn};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const FRIENDS: &str = include_str!("../friends.wat");
const LIST: &[u8] = include_bytes!("../list.wat");
const REDUCING: &[u8] = include_bytes!("../reducing-list.wat");
const PANE: &[u8] = b"\x87\x64home\x14\x0c\x19\x03\xe8\xf4\x84\x00\x01\x02\x03";

// A drawing guest that returns the text in the first operation. The
// fixture puts the single-character text at 23 in either request.
const DRAW: &str = r#"(component
  (core module $guest
    (memory (export "memory") 10)
    (data (i32.const 8) "\81\81\82\00\61?")
    (func (export "release") (param i32)
      (i32.store8 (i32.const 13) (i32.const 0)))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 32)
    (func (export "draw") (param $p i32) (param $n i32) (result i32)
      (if (i32.eqz (i32.load8_u (i32.const 13))) (then unreachable))
      (i32.store8 (i32.const 13) (i32.load8_u offset=23 (local.get $p)))
      (i32.store (i32.const 0) (i32.const 8))
      (i32.store (i32.const 4) (i32.const 6))
      (i32.const 0)))
  (core instance $i (instantiate $guest))
  (func (export "draw") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "draw")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc"))
      (post-return (core func $i "release")))))"#;

fn executable() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_lalia-highlight-worker"))
}

fn filter(w: &mut Worker, text: &str, flags: u8) -> u8 {
    // Give fuel exhaustion time to return an explicit fault here. The
    // application separately imposes its much shorter sample deadline.
    w.filter(
        text.to_owned(),
        flags & 1 != 0,
        flags & 2 != 0,
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap()
}

#[test]
fn fresh_instance_per_call() {
    let mut w = Worker::start(executable(), FRIENDS.as_bytes()).unwrap();
    assert_eq!(filter(&mut w, "🎦 film", 0), 3);
    assert_eq!(filter(&mut w, "", 3), 0);
    assert_eq!(filter(&mut w, &"x".repeat((256 << 10) - 5), 1), 0);
}

#[test]
fn drawing_guests_ignore_later_fields_and_never_receive_highlights() {
    assert!(Worker::start(executable(), DRAW.as_bytes()).is_err());
    assert!(Worker::drawing(executable(), FRIENDS.as_bytes()).is_err());
    let mut w = Worker::drawing(executable(), DRAW.as_bytes()).unwrap();
    let until = || Instant::now() + Duration::from_secs(5);
    assert!(
        w.filter(String::from("private"), false, false, until())
            .is_err()
    );
    for extra in [false, true] {
        // ["home", 20, 12, 1000, false, [0,1,2,3], [[1,7,0,"A"]]]
        let mut request =
            b"\x87\x64home\x14\x0c\x19\x03\xe8\xf4\x84\x00\x01\x02\x03\x81\x84\x01\x07\x00\x61A"
                .to_vec();
        if extra {
            request[0] += 1;
            request[18] += 1;
            request[23] = b'B';
            request.extend([0x82, 1, 2, 0xf6]);
        }
        let expected = if extra { b'B' } else { b'A' };
        assert_eq!(
            w.draw(request, until()).unwrap(),
            [0x81, 0x81, 0x82, 0, 0x61, expected]
        );
    }
    let mut filter = Worker::start(executable(), FRIENDS.as_bytes()).unwrap();
    assert!(filter.draw(vec![0x80], until()).is_err());
    assert!(filter.reduce(vec![0x80], until()).is_err());
    assert!(w.reduce(vec![0x80], until()).is_err());
    assert!(Worker::reducing(executable(), LIST).is_err());
    let mut w = Worker::reducing(executable(), REDUCING).unwrap();
    assert!(w.filter("private".into(), false, false, until()).is_err());
    assert!(w.reduce(vec![], until()).is_err());
    assert!(w.reduce(vec![0; 524_289], until()).is_err());
    assert_eq!(
        w.reduce(b"\x82\x64home\x81\x82\x02\xf6".to_vec(), until())
            .unwrap(),
        [0x80]
    );
    let empty = [PANE, &[0x80]].concat();
    let mut old = Worker::drawing(executable(), LIST).unwrap();
    assert_eq!(
        w.draw(empty.clone(), until()).unwrap(),
        old.draw(empty, until()).unwrap()
    );
}

#[test]
fn reduce_every_arrival_order_and_batch_boundary() {
    let mut worker = Worker::reducing(executable(), REDUCING).unwrap();
    let mut reduce = |ops: &[(usize, [u8; 2])]| {
        let mut request = b"\x83\x64home\x98".to_vec();
        request.push(u8::try_from(ops.len() + 1).unwrap());
        request.extend(b"\x83\x01\x63Tea\x80");
        for (_, [kind, value]) in ops {
            request.extend([0x83, *kind, *value, 0xf6]);
        }
        request.push(0xf4);
        let reply = worker
            .reduce(request, Instant::now() + Duration::from_secs(5))
            .unwrap();
        match reply.as_slice() {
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
    let until = || Instant::now() + Duration::from_secs(5);
    let guest = |len: &str| {
        let source = DRAW.replace("(i32.const 6)", len);
        Worker::drawing(executable(), source.as_bytes()).unwrap()
    };
    let mut w = guest("(i32.const 65536)");
    assert!(w.draw(vec![], until()).is_err());
    assert!(w.draw(vec![0; 524_289], until()).is_err());
    assert_eq!(w.draw(vec![0; 524_288], until()).unwrap().len(), 65_536);
    for len in ["(i32.const 0)", "(i32.const 65537)", "(unreachable)"] {
        let mut w = guest(len);
        assert!(w.draw(vec![0; 24], until()).is_err(), "{len}");
        assert!(w.draw(vec![0; 24], until()).is_err());
    }
}

#[test]
fn list_folds_by_target_across_future_fields() {
    let mut w = Worker::drawing(executable(), LIST).unwrap();
    let mut request = PANE.to_vec();
    request[0] += 1;
    request.push(0x80);
    let mut turn = |ops: &[u8]| {
        request[17] += 1;
        request.extend(ops);
        let mut data = request.clone();
        data.push(0xf6);
        w.draw(data, Instant::now() + Duration::from_secs(5))
            .unwrap()
    };
    let mut expected = b"\x98\x02\x81\x86\x03\x01\x68Add item\xf5\x01\x00".to_vec();
    let item = b"\x82\x87\x02\x1a\0\0\0\x14\x63Tea\xf5\x02\x1a\0\0\0\x0a";
    let button = b"\x86\x01\x1a\0\0\0\x15\x66Remove\xf5\x03\x1a\0\0\0\x0a";
    let shown = |checked| [expected.as_slice(), item, &[checked], button].concat();
    let add = b"\x85\x0a\x01\x00\x63Tea\x82\x01\x02";
    assert_eq!(turn(add), shown(0xf4));
    assert_eq!(turn(&[0x84, 11, 2, 10, 0xf5]), shown(0xf5));
    // A Set on a Set and values of the wrong type have no effect.
    assert_eq!(turn(&[0x84, 15, 2, 11, 0xf4]), shown(0xf5));
    assert_eq!(turn(&[0x84, 16, 2, 10, 0xf6]), shown(0xf5));
    assert_eq!(turn(&[0x84, 17, 3, 10, 0xf5]), shown(0xf5));
    assert_eq!(turn(&[0x84, 12, 2, 10, 0xf4]), shown(0xf4));
    let tea = shown(0xf4);
    expected[1] = 1;
    assert_eq!(turn(&[0x84, 13, 3, 10, 0xf6]), expected);
    assert_eq!(turn(&[0x84, 14, 2, 10, 0xf5]), expected);
    // A late earlier Add shifts Tea to a new storage position. Neither
    // key nor target may change, even when the text is identical.
    let moved = [PANE, b"\x82\x84\x13\x01\x00\x63Tea", add].concat();
    let after = w
        .draw(moved, Instant::now() + Duration::from_secs(5))
        .unwrap();
    assert_eq!(after[1], 3);
    assert!(after.ends_with(&tea[expected.len()..]), "Tea moved");
}

#[test]
fn full_list_turn() {
    let mut w = Worker::drawing(executable(), LIST).unwrap();
    // 62 Adds then 194 Sets on the last item. Each operation includes
    // 1024 text bytes, using trailing fields for the balance. A future
    // request field fills the remaining space up to the pipe limit.
    let mut request = PANE.to_vec();
    request[0] += 1;
    request.extend([0x99, 1, 0]);
    for id in 1..=256_u16 {
        request.extend([if id < 62 { 0x84 } else { 0x85 }, 0x19]);
        request.extend(id.to_be_bytes());
        if id <= 62 {
            request.extend([1, 0]);
        } else {
            request.extend([2, 0x18, 62, 0xf5]);
        }
        for n in if id == 62 {
            &[574_u16, 450][..]
        } else {
            &[1024][..]
        } {
            request.push(0x79);
            request.extend(n.to_be_bytes());
            request.resize(request.len() + usize::from(*n), b'x');
        }
    }
    request.push(0x5a);
    let extra = 524_288 - request.len() - 4;
    request.extend(u32::try_from(extra).unwrap().to_be_bytes());
    request.resize(524_288, 0);
    let start = Instant::now();
    let reply = w.draw(request, start + Duration::from_secs(5)).unwrap();
    eprintln!("512 KiB in, 64 KiB out: {:?}", start.elapsed());
    assert_eq!(reply.len(), 65_536);
    assert_eq!(reply[1], 63);
    assert_eq!(reply[15], 0xf4);
    assert_eq!(reply[reply.len() - 22], 0xf5);
    // One field and 64 independent Adds exceed the row limit.
    let mut many = [PANE, &[0x98, 64]].concat();
    for id in 1..=64 {
        many.extend([0x84, 0x18, id, 1, 0, 0x61, b'x']);
    }
    let full = w
        .draw(many, Instant::now() + Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        full,
        [vec![0x98, 65], [0x81, 0x82, 0, 0x60].repeat(65)].concat()
    );
}

#[test]
fn expired_call_cannot_return_advice() {
    let mut w = Worker::start(executable(), FRIENDS.as_bytes()).unwrap();
    let error = w
        .filter("film".into(), false, false, Instant::now())
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    let next = w
        .filter(
            String::new(),
            false,
            false,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap_err();
    assert_eq!(next.kind(), std::io::ErrorKind::BrokenPipe);
    let mut pane = Worker::reducing(executable(), REDUCING).unwrap();
    let question = b"\x82\x64home\x81\x82\x01\x63Tea".to_vec();
    let until = || Instant::now() + Duration::from_secs(5);
    let late = pane.reduce(question.clone(), Instant::now()).unwrap_err();
    assert_eq!(late.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(
        pane.reduce(question.clone(), until()).unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
    let mut fresh = Worker::reducing(executable(), REDUCING).unwrap();
    assert_eq!(
        fresh.reduce(question.clone(), until()).unwrap(),
        [0x81, 0x82, 0, 0xf5]
    );
    let trap = std::str::from_utf8(REDUCING).unwrap().replace(
        "(local.set $extra (i32.sub (call $head) (i32.const 2)))",
        "unreachable",
    );
    let mut faulty = Worker::reducing(executable(), trap.as_bytes()).unwrap();
    assert!(faulty.reduce(question, until()).is_err());
    assert_eq!(
        faulty
            .draw([PANE, &[0x80]].concat(), until())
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
    let mut bytes = FRIENDS.as_bytes().to_vec();
    bytes.resize(1 << 20, b' ');
    let mut worker = Worker::start(executable(), &bytes).unwrap();
    assert_eq!(filter(&mut worker, "film", 0), 3);
    bytes.push(b' ');
    assert_eq!(
        Worker::start(executable(), &bytes).err().unwrap().kind(),
        std::io::ErrorKind::InvalidInput
    );
}

#[test]
fn mention_and_reply_are_separate_facts() {
    let guest = FRIENDS.replace(
        "(block $done",
        "(i32.store8 (i32.const 0) (i32.add (local.get 2) (i32.mul (local.get 3) (i32.const 2)))) (block $done",
    );
    let mut w = Worker::start(executable(), guest.as_bytes()).unwrap();
    for flags in 0..=3 {
        assert_eq!(filter(&mut w, "", flags), flags);
    }
}

#[test]
fn invalid_requests_close_the_stream_without_a_reply() {
    for input in [vec![0; 4], vec![0, 0], vec![2, 0, 0, 0, 1]] {
        let (_process, mut send, mut receive) = spawn(executable()).unwrap();
        let mut ack = [0];
        receive.read_exact(&mut ack).unwrap();
        assert_eq!(ack, *b"A");
        let size = 0x8000_0000 | u32::try_from(DRAW.len()).unwrap();
        send.write_all(&size.to_le_bytes()).unwrap();
        send.write_all(DRAW.as_bytes()).unwrap();
        let mut result = [0];
        receive.read_exact(&mut result).unwrap();
        assert_eq!(result, [b'D']);
        send.write_all(&input).unwrap();
        drop(send);
        assert_eq!(receive.read(&mut result).unwrap(), 0);
    }
    for input in [
        vec![4],
        vec![0, 0, 0, 4, 0],
        vec![0, 1, 0, 0, 0, 0xff],
        vec![0, 2, 0, 0, 0, b'f'],
    ] {
        let (_process, mut send, mut receive) = spawn(executable()).unwrap();
        let mut ack = [0];
        receive.read_exact(&mut ack).unwrap();
        assert_eq!(ack, *b"A");
        send.write_all(&u32::try_from(FRIENDS.len()).unwrap().to_le_bytes())
            .unwrap();
        send.write_all(FRIENDS.as_bytes()).unwrap();
        let mut result = [0];
        receive.read_exact(&mut result).unwrap();
        assert_eq!(result, [b'R']);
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
        "(i32.store8 (i32.const 0) (i32.const 4))",
        "(i32.store16 (i32.const 0) (i32.const 259))",
    ] {
        let guest = FRIENDS.replace("(block $done", &format!("{code} (block $done"));
        let mut w = Worker::start(executable(), guest.as_bytes()).unwrap();
        assert_eq!(filter(&mut w, "", 0), 255, "{code}");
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
