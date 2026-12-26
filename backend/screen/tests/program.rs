//! The program that shares, as a real process with an invented screen.
use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lalia_proto::live::Quality;
use lalia_screen::{Captured, Demand, Feed, Program, Said, Screen, Share};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

/// Processes that this test started and that are still there. The tests of
/// this file run one after the other for it.
static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(target_os = "linux")]
fn children() -> usize {
    let threads = std::fs::read_dir("/proc/self/task").unwrap();
    let lists =
        threads.filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("children")).ok());
    lists.map(|list| list.split_whitespace().count()).sum()
}

#[cfg(target_os = "linux")]
async fn none_left() {
    let left = async {
        while children() > 0 {
            tokio::task::yield_now().await;
        }
    };
    let left = tokio::time::timeout(Duration::from_secs(60), left).await;
    assert!(left.is_ok(), "the program is still there");
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_come_from_the_program_and_a_stop_ends_it() {
    let _alone = ALONE.lock().await;
    let program = Program::new(
        Handle::current(),
        env!("CARGO_BIN_EXE_lalia-share").into(),
        vec!["--drawn".into()],
    );
    let (ask, demand) = watch::channel(Demand::default());
    let (out, mut captured) = mpsc::channel(1);
    program.share(demand, out);
    let opened = Captured::Opened {
        width: 640,
        height: 360,
    };
    assert_eq!(captured.recv().await, Some(opened));

    let feed = Arc::<Feed>::default();
    let (show, pictures) = mpsc::channel(4);
    let (answer, mut answers) = mpsc::channel(4);
    program.show(pictures, feed.clone(), answer);
    for groups in 1..4 {
        ask.send_replace(Demand {
            quality: Some(Quality::Normal),
            groups,
        });
        // Each demand gives a picture with which a viewer can begin.
        loop {
            let Some(Captured::Picture(picture)) = captured.recv().await else {
                panic!("the share ended");
            };
            let starts = picture.starts_group;
            show.send(picture).await.unwrap();
            answers.recv().await.unwrap();
            if starts {
                break;
            }
        }
        let shown = feed.take().unwrap();
        assert_eq!((shown.width, shown.height), (640, 360));
    }
    #[cfg(target_os = "linux")]
    assert_eq!(children(), 1);
    // Nobody reads any more, so the program waits at the pipe when it ends.
    drop(ask);
    #[cfg(target_os = "linux")]
    none_left().await;
    // The sender is dropped after the helper has been reaped.
    while let Some(event) = captured.recv().await {
        assert!(matches!(event, Captured::Picture(_)));
    }
}

/// The only thing that a share says if this script is the program.
#[cfg(unix)]
async fn with(script: &str) -> Option<Said> {
    one(all(script).await)
}

fn one(mut all: Vec<Said>) -> Option<Said> {
    assert!(all.len() < 2, "{all:?}");
    all.pop()
}

#[cfg(unix)]
async fn all(script: &str) -> Vec<Said> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join("share-program");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o700)).unwrap();
    says(path).await
}

async fn says(path: PathBuf) -> Vec<Said> {
    let screen: Arc<dyn Screen> = Arc::new(Program::new(Handle::current(), path, vec![]));
    let (say, mut said) = mpsc::unbounded_channel();
    let share = Share::<u8>::start(&screen, &Handle::current(), 1, 1, move |s| {
        say.send(s).ok();
    });
    share.settle(None, BTreeMap::new());
    let all = async {
        let mut all = Vec::new();
        while let Some(said) = said.recv().await {
            all.push(said);
        }
        all
    };
    let all = tokio::time::timeout(Duration::from_secs(60), all).await;
    #[cfg(target_os = "linux")]
    none_left().await;
    all.expect("the share does not end")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_share_that_cannot_start_says_why() {
    let _alone = ALONE.lock().await;
    let failed = |reason: &str| Some(Said::Failed(reason.into()));
    let missing = "this copy of Lalia came without lalia-share, which sharing needs";
    let absent = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no-such-helper");
    assert_eq!(one(says(absent).await), failed(missing));
    // The app does not know where it is. This name is in every PATH, and what
    // captures what is shared never comes from there.
    assert_eq!(one(says("sh".into()).await), failed(missing));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_program_reports_the_picker_answer_or_the_last_error() {
    let _alone = ALONE.lock().await;
    let failed = |reason: &str| Some(Said::Failed(reason.into()));
    let cancelled = "printf '\\001'; head -c 16 /dev/zero";
    assert_eq!(with(cancelled).await, Some(Said::Cancelled));
    let pipewire = "sharing needs PipeWire 0.3.48 or newer, \
                    and this computer has none or an older one";
    let loader = "lalia-share: error while loading shared libraries: libpipewire-0.3.so.0: \
                  cannot open shared object file: No such file or directory";
    let script = format!("echo '{loader}' >&2; exit 127");
    assert_eq!(with(&script).await, failed(pipewire));
    let loader = "lalia-share: symbol lookup error: undefined symbol: pw_stream_get_time_n";
    let script = format!("echo '{loader}' >&2; exit 127");
    assert_eq!(with(&script).await, failed(pipewire));

    // Whose window it is, and that is not the end.
    let number = |n: u8| format!("\\006\\000\\000\\000\\000\\000\\000\\000\\00{n}");
    let none = "\\000".repeat(8);
    let closed = format!("\\005{}{none}", "\\000".repeat(8));
    for (process, told) in [(7, Some(7)), (0, None)] {
        let script = format!("printf '{}{none}{closed}'", number(process));
        assert_eq!(
            all(&script).await,
            [Said::Window { process: told }, Said::Ended]
        );
    }

    // The window that was shared is closed.
    let closed = "printf '\\005'; head -c 16 /dev/zero";
    assert_eq!(with(closed).await, Some(Said::Ended));

    assert_eq!(with("echo no >&2; echo screen >&2").await, failed("screen"));
    let nothing = "the program that captures what you share ended";
    assert_eq!(with("exit 0").await, failed(nothing));
    // A library in it prints a line where a picture should be.
    let line = "echo 'a warning that is longer than one header'; exec sleep 600";
    assert_eq!(with(line).await, failed(nothing));
    // More words than a pipe holds.
    let many = "i=0; while [ $i -lt 9000 ]; do echo 'many words'; i=$((i+1)); done >&2";
    assert_eq!(with(many).await, failed("many words"));
}
