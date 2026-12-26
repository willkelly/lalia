//! Which process has the window behind a cast, asked at a stand-in for niri's
//! socket that answers with what `niri-ipc` 26.4.0 describes.
#![cfg(all(feature = "codec", unix))]
use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_screen::window_process;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

/// The windows have these numbers and processes. One is not told.
const WINDOWS: [(u64, Option<u32>); 4] = [(3, Some(300)), (4, None), (40, Some(41)), (7, Some(7))];

#[derive(Clone, Copy, Debug)]
enum Target {
    Nothing,
    Output,
    Window(usize),
    /// It was closed since.
    Gone,
}

#[derive(Clone, Copy, Debug)]
struct Cast {
    node: Option<u32>,
    target: Target,
    dynamic: bool,
}

/// How the socket behaves instead of answering.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    /// Older ones do not know the question.
    Refuses,
    HangsUp,
    Garbage,
    HalfALine,
    OtherShape,
}

fn casts(casts: &[Cast]) -> String {
    let one = |cast: &Cast| {
        let target = match cast.target {
            Target::Nothing => r#"{"Nothing":{}}"#.into(),
            Target::Output => r#"{"Output":{"name":"DP-1"}}"#.into(),
            Target::Window(at) => format!(r#"{{"Window":{{"id":{}}}}}"#, WINDOWS[at].0),
            Target::Gone => r#"{"Window":{"id":99}}"#.into(),
        };
        let node = cast.node.map_or("null".into(), |node| node.to_string());
        // The process of a cast is that of who records.
        format!(
            r#"{{"stream_id":1,"session_id":7,"kind":"PipeWire","target":{target},"is_dynamic_target":{},"is_active":true,"pid":77,"pw_node_id":{node}}}"#,
            cast.dynamic
        )
    };
    let all: Vec<_> = casts.iter().map(one).collect();
    format!(r#"{{"Ok":{{"Casts":[{}]}}}}"#, all.join(","))
}

fn windows(focused: usize) -> String {
    let one = |(at, (id, pid)): (usize, &(u64, Option<u32>))| {
        let pid = pid.map_or("null".into(), |pid| pid.to_string());
        format!(
            r#"{{"id":{id},"title":"a \"title\" of 40","app_id":"app","pid":{pid},"workspace_id":7,"is_focused":{}}}"#,
            at == focused
        )
    };
    let all: Vec<_> = WINDOWS.iter().enumerate().map(one).collect();
    format!(r#"{{"Ok":{{"Windows":[{}]}}}}"#, all.join(","))
}

async fn history(tc: &TestCase, at: usize) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let nodes = [Some(5), Some(50), Some(7), None];
    let mut all = Vec::new();
    // Each node has one cast at most.
    for node in nodes {
        if below(4) > 0 {
            let target = match below(7) {
                0 => Target::Nothing,
                1 => Target::Output,
                2 => Target::Gone,
                _ => Target::Window(below(WINDOWS.len())),
            };
            let dynamic = below(4) == 0;
            all.push(Cast {
                node,
                target,
                dynamic,
            });
        }
    }
    if below(2) == 0 {
        all.reverse();
    }
    let asked = [5, 50, 7, 6][below(4)];
    let faults = [
        Fault::Refuses,
        Fault::HangsUp,
        Fault::Garbage,
        Fault::HalfALine,
        Fault::OtherShape,
    ];
    // At the first question or at the second one.
    let fault = (below(3) == 0).then(|| (below(2), faults[below(faults.len())]));
    let answers = [casts(&all), windows(below(WINDOWS.len()))];

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("niri-{at}"));
    let listener = UnixListener::bind(&path).unwrap();
    let niri = tokio::spawn(async move {
        for (question, answer) in answers.iter().enumerate() {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut socket)
                .read_line(&mut line)
                .await
                .unwrap();
            assert_eq!(line, ["\"Casts\"\n", "\"Windows\"\n"][question]);
            let answer = match fault.filter(|(at, _)| *at == question) {
                None => format!("{answer}\n"),
                Some((_, Fault::Refuses)) => "{\"Err\":\"error parsing request\"}\n".into(),
                Some((_, Fault::HangsUp)) => continue,
                Some((_, Fault::Garbage)) => "\u{1b}[31m not JSON\n".into(),
                Some((_, Fault::HalfALine)) => answer[..answer.len() / 2].into(),
                Some((_, Fault::OtherShape)) => {
                    "{\"Ok\":{\"Casts\":7,\"Windows\":\"no\"}}\n".into()
                }
            };
            socket.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    let told = window_process(&path, asked).await;
    niri.abort();

    let cast = all.iter().find(|cast| cast.node == Some(asked));
    let expected = match cast {
        Some(&Cast {
            target: Target::Window(at),
            dynamic: false,
            ..
        }) if fault.is_none() => WINDOWS[at].1,
        _ => None,
    };
    assert_eq!(told, expected, "{asked} of {all:?} with {fault:?}");
}

#[test]
fn niri_tells_the_process_of_the_window_or_nothing() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut at = 0;
    Hegel::new(|tc| {
        at += 1;
        runtime.block_on(history(&tc, at));
    })
    .settings(Settings::new().test_cases(300))
    .run();
    let nobody = std::path::Path::new("/nowhere/niri");
    assert_eq!(runtime.block_on(window_process(nobody, 5)), None);
}
