//! Drawn sequences of a synthetic screen through the real software encoder and
//! decoder. Sizes, times, new viewers and lost groups are drawn.
use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_proto::live::Quality;
use lalia_screen::{Codec, Decoder, Encoder, GROUP, Image, Picture, Setting};
use std::time::Duration;

mod support;
use support::{looks_like, paint};

fn sequence(tc: &TestCase) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let setting = Setting {
        width: 160,
        height: 96,
        per_second: 30,
        kbit: 1000,
    };
    let (width, height) = [(160, 96), (320, 192), (640, 384), (162, 98)][below(4)];
    let mut at = Duration::from_secs(below(100_000) as u64);
    let image = |at, n| {
        let rgba = paint(width as usize, height as usize, n);
        Image::rgba(at, width, height, &rgba).unwrap()
    };
    let mut encoder = Encoder::new(setting, Codec::Software, &image(at, 0)).unwrap();
    let mut sent = Vec::<(usize, bool, Picture)>::new();
    let (mut viewer, mut group) = (true, at);
    let count = 20 + below(60);
    for n in 0..count {
        if n > 0 && below(12) == 0 {
            encoder.start_group().unwrap();
            viewer = true;
        }
        let pictures = encoder.encode(&image(at, n)).unwrap();
        assert!(pictures.len() <= 1, "low delay means one in, one out");
        for picture in pictures {
            assert_eq!(picture.at, at);
            assert!(!viewer || picture.starts_group, "a new viewer waits");
            // The step to the next picture can go past the limit once.
            assert!(picture.starts_group || at < group + GROUP);
            if picture.starts_group {
                group = at;
            }
            sent.push((n, viewer, picture));
            viewer = false;
        }
        // A still screen comes four times a second.
        at += [Duration::from_millis(33), Duration::from_millis(250)][below(2)];
    }
    assert!(sent.len() * 10 >= count * 8, "too many dropped pictures");

    // Somebody loses the rest of some groups.
    let mut decoder = Decoder::new(Codec::Software).unwrap();
    let mut whole = false;
    for (n, _, picture) in &sent {
        if picture.starts_group {
            whole = true;
        }
        if whole && !picture.starts_group && below(15) == 0 {
            whole = false;
        }
        if !whole {
            continue;
        }
        let shown = decoder.decode(picture).unwrap();
        assert_eq!(shown.len(), 1, "every picture is shown at once");
        let shown = &shown[0];
        assert_eq!((shown.at, shown.width, shown.height), (picture.at, 160, 96));
        assert!(looks_like(&shown.rgba, 160, 96, *n), "another picture");
    }
}

/// A window can be a sliver or larger than any screen.
#[test]
fn a_window_of_any_size_is_shared() {
    Hegel::new(|tc: TestCase| {
        let side = || {
            let most = tc.draw(gs::sampled_from(vec![8, 40, 1000, 2000]));
            2 * tc.draw(gs::integers::<u32>().min_value(1).max_value(most))
        };
        let (width, height) = (side(), side());
        let rgba = vec![120; (width * height * 4) as usize];
        let image = Image::rgba(Duration::ZERO, width, height, &rgba).unwrap();
        let (mut encoder, setting) =
            Encoder::best(Quality::Normal, Codec::Software, &image).unwrap();
        assert!(setting.width <= 1280 && setting.height <= 720);
        let pictures = encoder.encode(&image).unwrap();
        let shown = Decoder::new(Codec::Software)
            .unwrap()
            .decode(&pictures[0])
            .unwrap();
        assert_eq!(
            (shown[0].width, shown[0].height),
            (setting.width, setting.height)
        );
        // Its shape stays, but for the rounding and for slivers.
        if width.min(height) >= 100 && width.max(height) < 8 * width.min(height) {
            let (a, b) = (
                f64::from(width) / f64::from(height),
                f64::from(setting.width) / f64::from(setting.height),
            );
            assert!((a / b - 1.0).abs() < 0.03, "{width}x{height} {setting:?}");
        }
    })
    .settings(Settings::new().test_cases(60))
    .run();
}

#[test]
fn pictures_survive_lost_groups() {
    Hegel::new(|tc| sequence(&tc))
        .settings(Settings::new().test_cases(15))
        .run();
}
