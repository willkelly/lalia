use hegel::TestCase;
use hegel::generators as gs;

use crate::manifest_tests::manifests;
use crate::signature_tests::{PLAIN, keys, signing};
use crate::{Answer, Built, Choice, Manifest, Refused};

const HERE: &str = "linux-x64";

fn running(generation: u64, number: u64) -> Built {
    let mut keys = keys();
    keys.generation = generation;
    Built {
        number,
        version: "0.3.0".to_owned(),
        commit: [0; 20],
        keys,
    }
}

fn signed(release: &Manifest) -> String {
    signing(PLAIN).object(&release.write().unwrap())
}

/// Small numbers, so that every order of generation and number comes up.
#[hegel::test]
fn generation_and_number_decide_together(tc: TestCase) {
    let small = || gs::integers::<u64>().min_value(1).max_value(3);
    let mut release = tc.draw(manifests());
    (release.keys, release.number) = (tc.draw(small()), tc.draw(small()));
    let app = running(tc.draw(small()), tc.draw(small()));
    let object = signed(&release);
    let answer = app.answer(&Choice::default(), object.as_bytes(), None, HERE);

    let newer = release.keys > app.keys.generation
        || release.keys == app.keys.generation && release.number > app.number;
    let expected = match (newer, release.files.get(HERE)) {
        (false, _) => Answer::SameOrOlder,
        (true, None) => Answer::NotForThisSystem {
            version: release.version.clone(),
        },
        (true, Some(file)) => Answer::Newer {
            file: file.clone(),
            release: release.clone(),
        },
    };
    assert_eq!(answer, expected);

    // Once installed it is no offer any more.
    if newer {
        let app = running(release.keys, release.number);
        let answer = app.answer(&Choice::default(), object.as_bytes(), Some(&release), HERE);
        assert_eq!(answer, Answer::SameOrOlder);
    }
}

#[test]
fn the_same_number_with_other_content_is_told_apart() {
    let mine = Manifest::read(include_bytes!("../vectors/release.txt")).unwrap();
    let mut other = mine.clone();
    other.commit = [7; 20];
    let app = running(1, 7);
    let answer = |installed: Option<&Manifest>, offered: &Manifest| {
        app.answer(
            &Choice::default(),
            signed(offered).as_bytes(),
            installed,
            HERE,
        )
    };
    assert_eq!(answer(Some(&mine), &mine), Answer::SameOrOlder);
    assert_eq!(answer(Some(&mine), &other), Answer::OtherContent);
    assert_eq!(answer(None, &other), Answer::SameOrOlder);

    // A higher number for the file that is installed already would be offered for ever.
    let mut again = mine.clone();
    again.number = 9;
    assert_eq!(answer(Some(&mine), &again), Answer::SameOrOlder);
    again.files.get_mut(HERE).unwrap().sha256 = [1; 32];
    assert!(matches!(answer(Some(&mine), &again), Answer::Newer { .. }));
}

#[test]
fn each_refusal_has_its_row() {
    let rows = [
        (Refused::TooLarge, Answer::Unreadable),
        (Refused::NoSignature, Answer::Unreadable),
        (Refused::Text, Answer::Unreadable),
        (Refused::Magic, Answer::Unreadable),
        (Refused::Version, Answer::Unreadable),
        (Refused::UnknownKey, Answer::UnknownKey),
        (Refused::Namespace, Answer::BadSignature),
        (Refused::Reserved, Answer::Unreadable),
        (Refused::Hash, Answer::Unreadable),
        (Refused::Kind, Answer::Unreadable),
        (Refused::Length, Answer::Unreadable),
        (Refused::NoTouch, Answer::BadSignature),
        (Refused::Signature, Answer::BadSignature),
        (Refused::Manifest, Answer::Unreadable),
    ];
    for (why, row) in rows {
        assert_eq!(Answer::from(why), row, "{why:?}");
    }
    let app = running(1, 7);
    assert_eq!(
        app.answer(&Choice::default(), b"", None, HERE),
        Answer::Unreadable
    );
}
