use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;

use hegel::TestCase;
use hegel::generators as gs;

use crate::signature_tests::{PLAIN, TOUCHED, signing};
use crate::versions_tests::Place;
use crate::{Address, Choice, Damaged, Keys};

const FILE: &str = "versions/release-choice.txt";

fn own(seed: u8) -> Choice {
    let kind = if seed.is_multiple_of(2) {
        PLAIN
    } else {
        TOUCHED
    };
    let line = signing(kind).seed(seed).publisher();
    Choice {
        key: Some(Keys::one(&format!(" {line} a name\r\n")).unwrap()),
        address: None,
    }
}

fn fork() -> Option<Address> {
    Address::read("https://fork.example/lalia")
}

/// Whatever is not exactly what a save writes says nothing, and reading repairs nothing.
#[hegel::test]
fn a_choice_comes_back_whole_or_as_damaged(tc: TestCase) {
    let place = Place::new();
    let versions = place.versions();
    assert_eq!(versions.saved_choice(), Ok(Choice::default()));
    let choice = Choice {
        address: if tc.draw(gs::booleans()) {
            fork()
        } else {
            None
        },
        ..own(tc.draw(gs::integers::<u8>()))
    };
    versions.save_choice(&choice).unwrap();
    assert_eq!(versions.saved_choice(), Ok(choice.clone()));
    assert_eq!(place.names(), ["7", "release-choice.txt"]);

    let whole = fs::read_to_string(place.at(FILE)).unwrap();
    let key = whole.lines().nth(1).unwrap();
    let at = tc.draw(gs::integers::<usize>().max_value(whole.len() - 1));
    let mut changed = whole.clone().into_bytes();
    changed[at] ^= 0x80;
    let texts = [
        whole[..at].to_owned().into_bytes(),
        changed,
        format!("{whole}later something\n").into_bytes(),
        format!("{whole}{key}\n").into_bytes(),
        format!("{whole}address https://fork.example/\n").into_bytes(),
        format!("{whole}\n").into_bytes(),
        format!("{} a name\n", whole.trim_end()).into_bytes(),
        whole.replace('\n', "\r\n").into_bytes(),
        [whole.as_bytes(), &[b'\n'; 4096]].concat(),
        b"lalia release choice\nkey x\n".to_vec(),
        format!("lalia release choice\naddress https://a.example\n{key}\n").into_bytes(),
    ];
    for text in texts {
        // Cut right behind a line it is a whole file that chooses less. No save leaves that.
        let first = "lalia release choice\n";
        fs::write(place.at(FILE), &text).unwrap();
        let expected = if text == first.as_bytes() {
            Ok(Choice::default())
        } else if text == format!("{first}{key}\n").as_bytes() {
            Ok(Choice {
                address: None,
                ..choice.clone()
            })
        } else {
            Err(Damaged)
        };
        assert_eq!(versions.saved_choice(), expected);
        assert_eq!(fs::read(place.at(FILE)).unwrap(), text);
    }
    // Either button repairs it.
    let next = if tc.draw(gs::booleans()) {
        choice
    } else {
        Choice::default()
    };
    versions.save_choice(&next).unwrap();
    assert_eq!(versions.saved_choice(), Ok(next));
}

#[test]
fn a_stop_at_any_byte_of_a_save_keeps_the_old_choice() {
    let place = Place::new();
    let versions = place.versions();
    for old in [Choice::default(), own(3)] {
        versions.save_choice(&own(4)).unwrap();
        let new = fs::read(place.at(FILE)).unwrap();
        versions.save_choice(&old).unwrap();
        let before = place.names();
        for end in 0..=new.len() {
            fs::write(place.at(&format!("{FILE}.123")), &new[..end]).unwrap();
            assert_eq!(versions.saved_choice(), Ok(old.clone()));
        }
        versions.clear_stopped_saves().unwrap();
        assert_eq!(place.names(), before);
        assert_eq!(versions.saved_choice(), Ok(old));
    }
}

/// So a reader, or a stop, never meets half of the new one under the name of the file.
#[test]
fn a_save_never_writes_into_the_old_file() {
    let place = Place::new();
    let versions = place.versions();
    versions.save_choice(&own(3)).unwrap();
    let old = fs::read(place.at(FILE)).unwrap();
    let mut reader = fs::File::open(place.at(FILE)).unwrap();
    versions.save_choice(&own(4)).unwrap();
    let mut read = Vec::new();
    reader.read_to_end(&mut read).unwrap();
    assert_eq!(read, old);
    assert_eq!(versions.saved_choice(), Ok(own(4)));
}

#[test]
fn a_refused_save_keeps_the_old_choice_and_leaves_nothing() {
    let place = Place::new();
    let versions = place.versions();
    versions.save_choice(&own(3)).unwrap();
    let before = place.names();
    let rights = |mode| {
        fs::set_permissions(place.at("versions"), fs::Permissions::from_mode(mode)).unwrap();
    };
    rights(0o500);
    for next in [own(4), Choice::default()] {
        let why = versions.save_choice(&next).unwrap_err();
        assert_eq!(why.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(versions.saved_choice(), Ok(own(3)));
    }
    rights(0o700);
    // The disk takes the new file and refuses the last step.
    fs::remove_file(place.at(FILE)).unwrap();
    fs::create_dir(place.at(FILE)).unwrap();
    assert!(versions.save_choice(&own(4)).is_err());
    assert_eq!(place.names(), before);
}

#[test]
fn only_one_release_key_can_be_pasted() {
    let line = signing(TOUCHED).publisher();
    let shown: Vec<_> = Keys::one(&line).unwrap().fingerprints().collect();
    let listed = Keys::read(&format!("keys 1\n{line}\n")).unwrap();
    assert_eq!(
        listed.lines().next().unwrap(),
        format!("{TOUCHED} {} ", shown[0])
    );
    assert_eq!((shown.len(), shown[0].len()), (1, 50));
    for bad in [
        "",
        "ssh-rsa AAAA",
        "keys 1",
        &format!("{line}\n{}", signing(PLAIN).publisher()),
        &line[..line.len() - 4],
        // A security key that was made for something else.
        &line.replace("YWxpYS1y", "YWxpYi1y"),
    ] {
        assert_ne!(bad, line);
        assert!(Keys::one(bad).is_none(), "{bad}");
    }
}

/// What the person reads is where it goes.
#[test]
fn an_address_is_a_plain_folder_with_https() {
    for (line, kept) in [
        (
            " https://fork.example/lalia/ \n",
            "https://fork.example/lalia",
        ),
        ("https://a-b.example:8443", "https://a-b.example:8443"),
        ("https://192.168.1.5/.a/b..c", "https://192.168.1.5/.a/b..c"),
        // For the trial. The app takes it only where its service is there too.
        ("http://127.0.0.1:80/fork", "http://127.0.0.1:80/fork"),
    ] {
        let address = Address::read(line).unwrap();
        assert_eq!(address.as_str(), kept);
        assert_eq!(address.is_local(), kept.starts_with("http:"));
    }
    let long = |n: usize| format!("https://fork.example/{}", "a".repeat(n - 21));
    assert!(Address::read(&long(200)).is_some());
    for bad in [
        "",
        "fork.example",
        "http://fork.example",
        "http://127.0.0.1",
        "http://127.0.0.1:80@evil.example",
        "http://127.0.0.1.evil.example:80",
        "HTTPS://fork.example",
        "https://",
        "https:///lalia",
        "https://.example",
        "https://ours.example@evil.example",
        "https://me:word@evil.example/",
        "https://evil.example\\@ours.example",
        "https://fork.example/?a=b",
        "https://fork.example/#a",
        "https://f\u{f6}rk.example",
        "https://fork.example/\u{f6}",
        "https://fork.example:0",
        "https://fork.example:65536",
        "https://fork.example:",
        "https://fork.example/a b",
        // The network library would ask for another folder than the one that is shown.
        "https://fork.example/a/../b",
        "https://fork.example/./b",
        "https://fork.example/a/..",
        "https://fork.example/a/../",
        "https://fork.example/%2e%2e/b",
        "https://fork.example/a/.%2E",
        "https://fork.example/a%20b",
        "https://127.1",
        "https://fork.0x7f",
        "https://010.0.0.1",
        "https://fork.example\nkey x",
        &long(201),
    ] {
        assert_eq!(Address::read(bad), None, "{bad}");
    }
}
