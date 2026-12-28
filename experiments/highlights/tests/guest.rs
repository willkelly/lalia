//! Run the actual sandbox including the compiler. No profile or app required.
use hegel::{TestCase, generators as gs};
use lalia_highlight_desktop::{Worker, spawn};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const FRIENDS: &str = include_str!("../friends.wat");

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
    for input in [
        vec![4],
        vec![0, 0, 0, 4, 0],
        vec![0, 1, 0, 0, 0, 0xff],
        vec![0, 2, 0, 0, 0, b'f'],
    ] {
        let (_process, mut send, mut receive) = spawn(executable()).unwrap();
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
