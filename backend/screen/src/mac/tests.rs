//! Drive the picker callbacks by hand. No desktop, permission or native stream.
use std::future::{Future, poll_fn};
use std::task::Poll;
use std::time::Duration;

use hegel::{Hegel, Settings, TestCase, generators as gs};
use moq_video::{Color, FrameRate, I420, Size, Surface};

use super::*;
use crate::{PickedPcm, PickedSound, SoundGate};
use picker::AudioChange::{Disable, Enable, Keep};
use picker::Kind::{Display, Window};
use picker::{Application, Attempt, AudioTime, Pcm};

type Opening = IoFuture<'static, Result<Box<dyn Capture>, Refused>>;

fn ask() -> (Opening, picker::Attempt) {
    let (request, attempt) = picker::Request::simulated(FrameRate::new(60, 1).unwrap());
    (Box::new(Choice(request)).open(), attempt)
}

fn with_sound() -> (Opening, Attempt, PickedSound) {
    let (request, attempt) = picker::Request::simulated(FrameRate::new(60, 1).unwrap());
    let (source, sound) = PickedSource::simulated();
    let choice = Choice(request.with_sound(source));
    (Box::new(choice).open(), attempt, sound)
}

const NOW: AudioTime = AudioTime {
    ticks: 1,
    scale: 1,
    epoch: 0,
};
const SAMPLE: [[f32; 2]; 1] = [[0.25, -0.75]];

fn enable(attempt: &Attempt, generation: u64, sound: &PickedSound) -> (u64, SoundGate, PickedPcm) {
    let app = sound.current().expect("the current window");
    let (gate, pcm) = sound.enable(&app.key).unwrap();
    let Enable(id) = attempt.audio_change(generation, None) else {
        panic!("the current choice must enable its own output");
    };
    (id, gate, pcm)
}

#[test]
fn only_one_verified_foreign_window_owner_is_eligible() {
    let app = |pid, bundle: &str, name: &str| Application {
        pid,
        bundle: bundle.into(),
        name: name.into(),
    };
    let a = || app(11, "org.example.a", "A");
    let ours = "org.lalia.lalia";
    let verified = |windows, apps: &[Application]| a().verified(ours, 10, windows, apps);
    assert_eq!(verified(1, &[]).as_deref(), Some("A"));
    assert_eq!(verified(1, &[a()]).as_deref(), Some("A"));
    assert_eq!(verified(0, &[]), None);
    assert_eq!(verified(2, &[a()]), None);
    assert_eq!(verified(1, &[a(), a()]), None);
    assert_eq!(verified(1, &[app(12, "org.example.a", "A")]), None);
    assert_eq!(verified(1, &[app(11, "org.example.b", "A")]), None);
    assert_eq!(a().verified("", 10, 1, &[]), None);
    for invalid in [
        app(0, "a", "A"),
        app(-1, "a", "A"),
        app(10, "a", "A"),
        app(11, "org.Lalia.Lalia", "Other copy"),
        app(11, "", "A"),
        app(11, "a", " "),
        app(11, "a", "A\nB"),
    ] {
        assert_eq!(invalid.verified(ours, 10, 1, &[]), None);
    }
}

#[test]
fn stereo_order_and_frame_bounds_are_checked_before_publication() {
    let flat = Pcm::Interleaved(&[0.25, -0.75, 0.5, -0.25]);
    let planes = Pcm::Planar(&[0.25, 0.5], &[-0.75, -0.25]);
    for layout in [flat, planes] {
        assert_eq!(layout.stereo(2).unwrap(), [[0.25, -0.75], [0.5, -0.25]]);
    }
    assert!(Pcm::Interleaved(&[]).stereo(0).is_none());
    assert!(Pcm::Interleaved(&[0.; 3]).stereo(2).is_none());
    assert!(Pcm::Planar(&[0.; 2], &[0.]).stereo(2).is_none());
    assert!(Pcm::Interleaved(&[0.; 9602]).stereo(4801).is_none());
}

#[tokio::test]
async fn off_during_enable_and_rapid_repicks_replace_the_audio_output() {
    let (mut open, attempt, sound) = with_sound();
    let a = attempt.chosen(Window).unwrap();
    attempt.owner(a, "A".into());
    assert!(sound.current().is_none());
    assert!(attempt.started(a, 32, 24));
    let capture = opened(&mut open).await;
    let pick = sound.current().unwrap();
    let (old, gate, pcm) = enable(&attempt, a, &sound);
    attempt.samples(a, old, NOW, &SAMPLE);
    let mut out = [[0.; 2]];
    assert_eq!(pcm.read(&mut out), Some(0));
    assert!(sound.disable(&pick.key));
    assert_eq!(attempt.audio_change(a, Some(old)), Disable);
    let (id, live, next) = enable(&attempt, a, &sound);
    assert_ne!(old, id);
    attempt.audio_started(a, old, NOW);
    attempt.audio_failed(a, old);
    assert_eq!(attempt.audio_change(a, Some(old)), Disable);
    assert!(!gate.valid());
    assert_eq!(pcm.read(&mut out), None);
    attempt.audio_started(a, id, NOW);
    attempt.cancelled();
    attempt.picture(a, picture(Size::new(64, 48), Color::BT709));
    assert_eq!(attempt.audio_change(a, Some(id)), Keep);
    attempt.samples(a, old, NOW, &SAMPLE);
    for at in [
        AudioTime {
            ticks: 47_999,
            scale: 48_000,
            epoch: 0,
        },
        AudioTime { epoch: 1, ..NOW },
        AudioTime { scale: 0, ..NOW },
    ] {
        assert!(!attempt.accepts_audio(a, id, at));
        attempt.samples(a, id, at, &SAMPLE);
    }
    assert_eq!(next.read(&mut out), Some(0));
    assert!(attempt.accepts_audio(a, id, NOW));
    attempt.samples(a, id, NOW, &SAMPLE);
    assert_eq!(next.read(&mut out), Some(1));
    assert_eq!(out, SAMPLE);
    attempt.samples(a, id, NOW, &SAMPLE);
    let b = attempt.repick(Window).unwrap();
    assert!(!live.send(|| panic!("old line drained during repick")));
    assert_eq!(next.read(&mut out), None);
    assert!(sound.current().is_none());
    attempt.owner(b, "B".into());
    let c = attempt.repick(Window).unwrap();
    attempt.owner(c, "A".into());
    attempt.owner(b, "B".into());
    assert!(!attempt.started(b, 32, 24));
    assert!(sound.current().is_none());
    assert!(attempt.started(c, 32, 24));
    assert_eq!(sound.current().unwrap().name, "A");
    assert!(sound.enable(&pick.key).is_none());
    let (current, final_gate, last) = enable(&attempt, c, &sound);
    attempt.audio_started(c, current, NOW);
    attempt.inactive(a);
    attempt.samples(a, id, NOW, &SAMPLE);
    attempt.audio_failed(a, id);
    assert_eq!(last.read(&mut out), Some(0));
    attempt.audio_failed(c, current);
    assert!(final_gate.failed());
    assert_eq!(last.read(&mut out), None);
    assert!(attempt.active());
    let (_, retry, _reader) = enable(&attempt, c, &sound);
    attempt.inactive(c);
    assert!(!retry.valid());
    assert!(!attempt.active());
    drop(capture);
}

#[tokio::test]
async fn sleep_ends_choosing_starting_and_live_capture_before_any_reply() {
    for stage in 0..=3 {
        let (mut open, attempt, sound) = with_sound();
        if stage == 0 {
            attempt.sleep();
            assert!(attempt.chosen(Window).is_none());
            assert!(matches!(refused(open).await, Refused::Ended));
            continue;
        }
        let generation = attempt.chosen(Window).unwrap();
        attempt.owner(generation, "A".into());
        if stage == 1 {
            attempt.sleep();
            assert!(!attempt.started(generation, 32, 24));
            assert!(matches!(refused(open).await, Refused::Ended));
            assert!(sound.current().is_none());
            continue;
        }
        assert!(attempt.started(generation, 32, 24));
        let mut capture = opened(&mut open).await;
        let (id, gate, reader) = enable(&attempt, generation, &sound);
        if stage == 3 {
            attempt.audio_started(generation, id, NOW);
            attempt.samples(generation, id, NOW, &SAMPLE);
        }
        attempt.sleep();
        assert!(!gate.valid());
        attempt.audio_started(generation, id, NOW);
        attempt.samples(generation, id, NOW, &SAMPLE);
        attempt.picture(generation, picture(Size::new(32, 24), Color::BT709));
        assert!(sound.current().is_none());
        assert!(attempt.repick(Window).is_none());
        assert_eq!(reader.read(&mut [[0.; 2]]), None);
        assert!(matches!(once(capture.next()).await, Poll::Ready(Ok(None))));
    }
}

async fn once<T>(future: impl Future<Output = T>) -> Poll<T> {
    let mut future = std::pin::pin!(future);
    poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx))).await
}

async fn opened(open: &mut Opening) -> Box<dyn Capture> {
    let Poll::Ready(Ok(Ok(capture))) = once(open).await else {
        panic!("start should open the capture immediately");
    };
    assert_eq!(capture.size(), (32, 24));
    assert!(capture.window().is_none());
    capture
}

async fn refused(open: Opening) -> Refused {
    let Poll::Ready(Ok(Err(reason))) = once(open).await else {
        panic!("expected a refusal");
    };
    reason
}

// The colour label distinguishes two windows even when their sizes agree.
fn picture(size: Size, tag: Color) -> Surface {
    let pixels = vec![128; I420::len(size).unwrap()];
    Surface::I420(I420::new(size, pixels).unwrap().with_color(tag))
}

#[tokio::test]
async fn stop_wins_even_if_the_answer_is_ready() {
    for polled in [false, true] {
        let (mut open, attempt) = ask();
        if polled {
            assert!(once(&mut open).await.is_pending());
        }
        drop(open);
        assert!(!attempt.active());
        assert_eq!(attempt.chosen(Window), None);
    }

    // Both orders of start and Stop, before the caller takes the result.
    for started in [false, true] {
        let (mut open, attempt) = ask();
        assert!(once(&mut open).await.is_pending());
        let generation = attempt.chosen(Window).unwrap();
        if started {
            assert!(attempt.started(generation, 32, 24));
        }
        drop(open);
        assert!(!attempt.active());

        let (mut next, fresh) = ask();
        assert_ne!(attempt.id(), fresh.id());
        assert!(!attempt.started(generation, 32, 24));
        attempt.cancelled();
        attempt.failed(1, -1);
        assert!(fresh.choosing());
        assert!(once(&mut next).await.is_pending());
        let current = fresh.chosen(Display).unwrap();
        assert!(fresh.started(current, 32, 24));
        let mut capture = opened(&mut next).await;
        attempt.picture(generation, picture(Size::new(32, 24), Color::BT601));
        attempt.ended(generation);
        assert!(once(capture.next()).await.is_pending());
        drop(capture);
        assert!(!fresh.active());
    }
}

#[tokio::test]
async fn the_first_refusal_reaches_the_caller() {
    let (open, attempt) = ask();
    attempt.cancelled();
    attempt.failed(1, -1);
    assert!(matches!(refused(open).await, Refused::Cancelled));
    assert!(!attempt.active());

    let (open, attempt) = ask();
    attempt.failed(1, -1);
    attempt.cancelled();
    let Refused::Failed(reason) = refused(open).await else {
        panic!("picker failure was lost");
    };
    assert_eq!(
        reason,
        "macOS did not open the dialog for choosing a screen or window. Try again"
    );
    assert!(!attempt.active());
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Start,
    Paint,
    Resize,
    Idle,
    Blank,
    Cancel,
    Repick,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Close,
    StopDuringReplacement,
    ChangeKind,
    Fail,
}

async fn history(tc: &TestCase) {
    use Act::*;
    use End::*;

    let (kind, other) = if tc.draw(gs::booleans()) {
        (Window, Display)
    } else {
        (Display, Window)
    };
    let (mut open, attempt, sound) = with_sound();
    assert!(once(&mut open).await.is_pending());
    let mut generation = attempt.chosen(kind).unwrap();
    assert!(attempt.install(generation));
    let mut installed = generation;
    // Even if presented with an owner, a display cannot offer sound.
    let mut known = tc.draw(gs::booleans());
    if known {
        attempt.owner(generation, "A".into());
    }
    let mut blank = false;
    let mut recording: Option<(u64, SoundGate, PickedPcm)> = None;
    assert_eq!(attempt.chosen(other), None);
    attempt.cancelled();
    assert!(once(&mut open).await.is_pending());

    // Only a successful start makes the latest picture visible. A blank
    // or a new selection erases even a picture the viewer hasn't read.
    let mut starting = true;
    let mut size = Size::new(32, 24);
    let mut painted = false;
    let mut capture = None;
    let mut previous = None;
    let mut retired = None;
    for _ in 0..tc.draw(gs::integers::<u32>().max_value(24)) {
        let actions = if starting {
            vec![Start, Start, Start, Paint, Blank, Cancel, Repick, Repick]
        } else {
            vec![Paint, Resize, Idle, Blank, Cancel, Repick]
        };
        let act = tc.draw(gs::sampled_from(actions));
        match act {
            Start => {
                if installed != generation {
                    assert!(attempt.install(generation));
                    attempt.user_stopped(installed);
                    installed = generation;
                }
                assert!(attempt.started(generation, size.width, size.height));
                starting = false;
                if capture.is_none() {
                    capture = Some(opened(&mut open).await);
                }
            }
            Paint | Resize => {
                if act == Resize {
                    size = Size::new(size.height, size.width);
                }
                attempt.picture(generation, picture(size, Color::BT601));
                attempt.picture(generation, picture(size, Color::BT709));
                painted = true;
                blank = false;
            }
            Idle => {}
            Blank => {
                attempt.picture(generation, picture(size, Color::BT601));
                attempt.blank(generation);
                painted = false;
                blank = true;
            }
            Cancel => attempt.cancelled(),
            Repick => {
                let old = generation;
                attempt.picture(old, picture(size, Color::BT601));
                generation = attempt.repick(kind).unwrap();
                known = tc.draw(gs::booleans());
                if known {
                    attempt.owner(generation, "A".into());
                }
                blank = false;
                assert_ne!(old, generation);
                retired = Some(old);
                assert!(!attempt.started(old, 32, 24));
                attempt.ended(old);
                attempt.inactive(old);
                attempt.stream_failed(old, 2, -2);
                starting = true;
                painted = false;
            }
        }
        // Even a late picture the same size as a fresh one must lose.
        if let Some(old) = retired {
            attempt.blank(old);
            attempt.picture(old, picture(size, Color::BT601));
        }
        let eligible = kind == Window && !starting && known && !blank;
        assert_eq!(sound.current().is_some(), eligible, "after {act:?}");
        if eligible {
            let (id, gate, reader) = recording.get_or_insert_with(|| {
                let on = enable(&attempt, generation, &sound);
                attempt.audio_started(generation, on.0, NOW);
                on
            });
            assert!(gate.valid());
            let mut out = [[0.; 2]];
            attempt.samples(generation, *id, NOW, &SAMPLE);
            assert_eq!(reader.read(&mut out), Some(1));
            assert_eq!(out, SAMPLE);
        } else if let Some((id, gate, reader)) = recording.take() {
            assert!(!gate.valid());
            assert!(!gate.failed());
            attempt.audio_started(generation, id, NOW);
            attempt.samples(generation, id, NOW, &SAMPLE);
            assert_eq!(reader.read(&mut [[0.; 2]]), None);
        }
        tokio::time::advance(Duration::from_millis(250)).await;
        assert!(attempt.active());
        let Some(capture) = &mut capture else {
            assert!(once(&mut open).await.is_pending());
            continue;
        };
        let next = once(capture.next()).await;
        if painted && !starting {
            let Poll::Ready(Ok(Some(image))) = next else {
                panic!("missing picture after {act:?}");
            };
            assert_eq!(image.shape(), (size, Color::BT709), "after {act:?}");
            let at = image.at().unwrap();
            assert!(previous.is_none_or(|last| at > last));
            previous = Some(at);
        } else {
            assert!(next.is_pending(), "unexpected picture or end after {act:?}");
        }
    }

    let end = tc.draw(gs::sampled_from(vec![
        Close,
        StopDuringReplacement,
        ChangeKind,
        Fail,
    ]));
    attempt.picture(generation, picture(size, Color::BT601));
    match end {
        Close => attempt.ended(generation),
        StopDuringReplacement => {
            generation = attempt.repick(kind).unwrap();
            attempt.owner(generation, "B".into());
            attempt.picture(generation, picture(size, Color::BT601));
            attempt.user_stopped(installed);
            assert!(!attempt.install(generation));
        }
        ChangeKind => assert_eq!(attempt.repick(other), None),
        Fail => attempt.stream_failed(generation, 2, -2),
    }
    assert!(!attempt.active());
    assert!(sound.current().is_none());
    if let Some((_, gate, _)) = recording {
        assert!(!gate.valid());
    }
    assert!(!attempt.started(generation, 32, 24));
    attempt.picture(generation, picture(size, Color::BT709));
    if let Some(mut capture) = capture {
        let next = once(capture.next()).await;
        if end == Fail {
            assert!(matches!(next, Poll::Ready(Err(_))));
        } else {
            assert!(matches!(next, Poll::Ready(Ok(None))));
        }
        attempt.stream_failed(generation, 2, -2);
        assert!(matches!(once(capture.next()).await, Poll::Ready(Ok(None))));
    } else {
        let reason = refused(open).await;
        if end == Fail {
            assert!(matches!(reason, Refused::Failed(why) if !why.is_empty()));
        } else {
            assert!(matches!(reason, Refused::Ended));
        }
    }
}

#[test]
fn only_the_latest_visible_picture_of_the_current_selection_reaches_the_viewer() {
    Hegel::new(|tc| {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(history(&tc));
    })
    .settings(Settings::new().test_cases(150))
    .run();
}
