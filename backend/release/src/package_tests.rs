use super::package::{Interface, Invalid, MAX_LEN, header, open, valid_name};
use crate::signature_tests::{PLAIN, Signing, TOUCHED, signing};
use hegel::TestCase;
use hegel::generators as gs;
use sha2::{Digest, Sha256};

const VECTOR: &str = include_str!("../vectors/extension.txt");
const BODY: &[u8] = b"\0asm\x0d\0\x01\0";

fn author() -> Signing {
    signing(PLAIN).namespace("lalia-extension")
}

fn signed(key: &Signing, text: &str, body: &[u8]) -> Vec<u8> {
    [key.object(text).as_bytes(), body].concat()
}

#[test]
fn agrees_with_openssh() {
    let object = [VECTOR.as_bytes(), BODY].concat();
    let package = open(&object).unwrap();
    assert_eq!(package.name, "friends");
    assert_eq!(package.publisher, VECTOR.lines().next().unwrap());
    assert_eq!(package.component, BODY);
    let text = header(package.publisher, "friends", BODY).unwrap();
    assert_eq!(text, VECTOR.split_once("-----BEGIN").unwrap().0);
    assert_eq!(package.pin, <[u8; 32]>::from(Sha256::digest(&object)));
}

#[hegel::test]
fn only_the_original_bytes_read_back(tc: TestCase) {
    let key = author();
    let publisher = key.publisher();
    let chars = gs::sampled_from(b"abcdefghijklmnopqrstuvwxyz0123456789-".to_vec());
    let suffix = tc.draw(gs::vecs(chars).max_size(31));
    let name = format!("x{}", String::from_utf8(suffix).unwrap());
    assert!(valid_name(&name));
    let body = tc.draw(gs::binary().min_size(1).max_size(512));
    let text = header(&publisher, &name, &body).unwrap();
    let mut object = signed(&key, &text, &body);
    let package = open(&object).unwrap();
    assert_eq!(
        (package.publisher, package.name),
        (publisher.as_str(), name.as_str())
    );
    assert_eq!(package.component, body);
    assert_eq!(package.pin, <[u8; 32]>::from(Sha256::digest(&object)));

    let end = object.len() - body.len();
    for range in [0..text.len(), text.len()..end, end..object.len()] {
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(range.start)
                .max_value(range.end - 1),
        );
        object[at] ^= 1;
        assert!(open(&object).is_err(), "changed byte {at}");
        object[at] ^= 1;
        assert!(open(&object[..at]).is_err(), "cut at {at}");
    }
    object.push(0);
    assert!(open(&object).is_err(), "trailing byte");
}

#[test]
fn the_signed_interface_selects_exactly_one_request() {
    let key = author();
    let publisher = key.publisher();
    let draw = Interface::Drawing;
    let text = draw.header(&publisher, "tasks", BODY).unwrap();
    assert!(text.contains("\nlalia:panes/drawing\ndraw:home\n"));
    let object = signed(&key, &text, BODY);
    assert_eq!(draw.open(&object).unwrap().component, BODY);
    let reduce = Interface::Reducing;
    assert_eq!(reduce.open(&object).unwrap_err(), Invalid::Header);
    let header_text = reduce.header(&publisher, "tasks", BODY).unwrap();
    assert!(header_text.contains("\nlalia:panes/reducing\ndraw:home\n"));
    let reducing = signed(&key, &header_text, BODY);
    assert_eq!(reduce.open(&reducing).unwrap().component, BODY);
    let named = Interface::Named { clean_list: false };
    let package = signed(
        &key,
        &named.header(&publisher, "tasks", BODY).unwrap(),
        BODY,
    );
    let clean = Interface::Named { clean_list: true };
    let request = clean.header(&publisher, "tasks", BODY).unwrap();
    let cleaning = signed(&key, &request, BODY);
    assert_eq!(clean.open(&cleaning).unwrap().interface, clean);
    assert_eq!(named.open(&cleaning).unwrap_err(), Invalid::Header);
    assert_eq!(clean.open(&package).unwrap_err(), Invalid::Header);
    let mut stripped = cleaning;
    let start = request.find("+clean-list").unwrap();
    stripped.drain(start..start + "+clean-list".len());
    assert!(matches!(named.open(&stripped), Err(Invalid::Signature(_))));
    assert_eq!(named.open(&package).unwrap().component, BODY);
    assert_eq!(named.open(&reducing).unwrap_err(), Invalid::Header);
    assert_eq!(reduce.open(&package).unwrap_err(), Invalid::Header);
    assert_eq!(draw.open(&reducing).unwrap_err(), Invalid::Header);
    assert_eq!(open(&reducing).unwrap_err(), Invalid::Header);
    assert_eq!(open(&object).unwrap_err(), Invalid::Header);
    let filter = header(&publisher, "tasks", BODY).unwrap();
    assert_eq!(
        draw.open(&signed(&key, &filter, BODY)).unwrap_err(),
        Invalid::Header
    );
    for wrong in [
        text.replace("draw:home", "read+mark"),
        text.replace("draw:home", "draw:home+read"),
        text.replace("draw:home", "draw:other"),
        text.replace("panes/drawing", "alerts/highlight"),
    ] {
        let object = signed(&key, &wrong, BODY);
        assert!(draw.open(&object).is_err(), "drawing request");
        assert!(open(&object).is_err(), "highlight request");
    }
}

#[test]
fn the_command_word_is_signed_and_independent_of_the_package_name() {
    use super::package::{CommandWord, inspect};
    let key = author();
    let command = Interface::Command(CommandWord::new("units").unwrap());
    let text = command.header(&key.publisher(), "metric", BODY).unwrap();
    assert!(text.contains("\nlalia:chat/command\nsubmit:units\n"));
    let package = signed(&key, &text, BODY);
    assert_eq!(inspect(&package).unwrap().interface, command);
    assert_eq!(command.open(&package).unwrap().name, "metric");
    assert!(Interface::Drawing.open(&package).is_err());
    assert!(open(&package).is_err());
    let mut changed = text.replace("submit:units", "submit:roll").into_bytes();
    changed.extend_from_slice(&package[text.len()..]);
    assert!(matches!(inspect(&changed), Err(Invalid::Signature(_))));
    let dice = text.replace("submit:units", "submit:roll+random+post");
    let mut roll = CommandWord::new("roll").unwrap();
    roll.random_post = true;
    let posting = Interface::Command(roll);
    assert_eq!(
        posting.header(&key.publisher(), "metric", BODY).unwrap(),
        dice
    );
    assert_eq!(
        inspect(&signed(&key, &dice, BODY)).unwrap().interface,
        posting
    );
    assert!(posting.open(&package).is_err());
    for bad in ["", "A", "/units", "x y", "x+post", "x+random", "a:b"] {
        let wrong = text.replace("submit:units", &format!("submit:{bad}"));
        assert_eq!(
            inspect(&signed(&key, &wrong, BODY)).unwrap_err(),
            Invalid::Header
        );
    }
    let longest = "x".repeat(32);
    assert_eq!(CommandWord::new(&longest).unwrap().as_str(), longest);
    assert!(CommandWord::new(&"x".repeat(33)).is_err());
}

#[test]
fn dated_saving_requires_a_separately_signed_request() {
    let key = author();
    let reader = Interface::Dated { save: false };
    let writer = Interface::Dated { save: true };
    for (kind, other) in [(reader, writer), (writer, reader)] {
        let text = kind.header(&key.publisher(), "dates", BODY).unwrap();
        let object = signed(&key, &text, BODY);
        assert_eq!(kind.open(&object).unwrap().component, BODY);
        for wrong in [
            other,
            Interface::Drawing,
            Interface::Named { clean_list: false },
        ] {
            assert_eq!(wrong.open(&object).unwrap_err(), Invalid::Header);
        }
        let mut changed = other
            .header(&key.publisher(), "dates", BODY)
            .unwrap()
            .into_bytes();
        changed.extend_from_slice(&object[text.len()..]);
        assert!(matches!(other.open(&changed), Err(Invalid::Signature(_))));
    }
}

#[test]
fn directory_sources_are_signed_together_and_cannot_grant_writes() {
    use super::package::{Sources, inspect};
    let key = author();
    let publisher = key.publisher();
    let mut requests = Vec::new();
    for flag in [false, true] {
        requests.push(Sources::People { presence: flag });
        requests.push(Sources::Channels { unread: flag });
        for unread in [false, true] {
            requests.push(Sources::Both {
                presence: flag,
                unread,
            });
        }
    }
    for &source in &requests {
        let kind = Interface::Directory(source);
        let text = kind.header(&publisher, "directory", BODY).unwrap();
        let object = signed(&key, &text, BODY);
        assert_eq!(inspect(&object).unwrap().interface, kind);
        for &other in &requests {
            assert_eq!(
                Interface::Directory(other).open(&object).is_ok(),
                source == other
            );
        }
        for other in [
            Interface::Highlight,
            Interface::Drawing,
            Interface::Reducing,
            Interface::Named { clean_list: true },
            Interface::Named { clean_list: false },
        ] {
            assert_eq!(other.open(&object).unwrap_err(), Invalid::Header);
        }
    }
    let full = Interface::Directory(Sources::Both {
        presence: true,
        unread: true,
    });
    let text = full.header(&publisher, "directory", BODY).unwrap();
    let request = "draw:home+people+presence+channels+unread";
    assert!(text.contains(&format!("\nlalia:panes/directory\n{request}\n")));
    for bad in [
        "draw:home",
        "draw:home+unread",
        "draw:home+channels+presence",
        "draw:home+people+unread",
        "draw:home+people+people",
        "draw:home+channels+people",
        "draw:home+people+",
        "read+mark",
    ] {
        assert_eq!(
            inspect(&signed(&key, &text.replace(request, bad), BODY)).unwrap_err(),
            Invalid::Header
        );
    }
    let newer = text.replace(request, "draw:home+people+future");
    let mut unknown = signed(&key, &newer, BODY);
    assert_eq!(inspect(&unknown).unwrap_err(), Invalid::Newer);
    *unknown.last_mut().unwrap() ^= 1;
    assert_eq!(inspect(&unknown).unwrap_err(), Invalid::Digest);
    let object = signed(&key, &text, BODY);
    for change in [
        newer,
        text.replace("+presence", ""),
        text.replace("+channels+unread", ""),
    ] {
        let altered = [change.as_bytes(), &object[text.len()..]].concat();
        assert!(matches!(inspect(&altered), Err(Invalid::Signature(_))));
    }
}

#[test]
fn refuses_even_when_the_author_signed_it() {
    let key = author();
    let publisher = key.publisher();
    let good = header(&publisher, "friends", BODY).unwrap();
    let hash = hex::encode(Sha256::digest(BODY));
    for bad in [
        good.replace(&publisher, &format!("{publisher} ")),
        good.replace(&publisher, &format!("{publisher} test")),
        good.replace("read+mark", "read+suppress"),
        good.replace("read+mark", "read+mark\nextra"),
        good.replace("alerts", "other"),
        good.replace('\n', "\r\n"),
        good.replace("\n8\n", "\n08\n"),
        good.replace("\n8\n", "\n+8\n"),
        good.replace("\n8\n", "\n18446744073709551616\n"),
        good.replace(&hash, &hash.to_uppercase()),
        good.replace(&hash, &"0".repeat(64)),
    ] {
        assert!(open(&signed(&key, &bad, BODY)).is_err(), "{bad}");
    }
    for name in [
        "",
        "-x",
        "3",
        "A",
        "á",
        "x.y",
        "x/y",
        "x\nx",
        &"a".repeat(33),
    ] {
        assert!(header(&publisher, name, BODY).is_err(), "{name}");
        assert!(!valid_name(name), "{name}");
        let bad = good.replace("friends", name);
        assert!(open(&signed(&key, &bad, BODY)).is_err(), "{name}");
    }
    let touched = signing(TOUCHED).namespace("lalia-extension");
    let bad = good.replace(&publisher, &touched.publisher());
    assert!(open(&signed(&touched, &bad, BODY)).is_err());
}

#[test]
fn binds_the_header_to_its_publisher_and_namespace() {
    let key = author();
    let good = header(&key.publisher(), "friends", BODY).unwrap();
    let other = good.replace(&key.publisher(), VECTOR.lines().next().unwrap());
    assert!(open(&signed(&key, &other, BODY)).is_err());
    assert!(open(&signed(&signing(PLAIN), &good, BODY)).is_err());
    let renamed = key.object(&good).replace("friends", "another");
    assert!(open(&[renamed.as_bytes(), BODY].concat()).is_err());
    let doubled = key.object(&good).replace("-----END", "\n-----END");
    assert!(open(&[doubled.as_bytes(), BODY].concat()).is_err());
}

#[test]
fn bounds_the_component_separately_from_the_metadata() {
    let key = author();
    let publisher = key.publisher();
    let name = "a".repeat(32);
    let limit = 1024 * 1024;
    assert_eq!(MAX_LEN, limit + 8192);
    for size in [0, 1, limit, limit + 1] {
        let body = vec![0; size];
        let hash = hex::encode(Sha256::digest(&body));
        let text =
            format!("{publisher}\n{name}\nlalia:alerts/highlight\nread+mark\n{size}\n{hash}\n");
        let valid = size == 1 || size == limit;
        assert_eq!(header(&publisher, &name, &body).is_ok(), valid);
        assert_eq!(open(&signed(&key, &text, &body)).is_ok(), valid);
    }
    assert_eq!(open(&vec![0; MAX_LEN + 1]).unwrap_err(), Invalid::Size);
    // Exactly 8 KiB may reach signature validation. One more byte may not.
    let mut metadata = VECTOR.as_bytes().to_vec();
    metadata.resize(8192, b'\n');
    let object = [metadata.as_slice(), BODY].concat();
    assert!(matches!(open(&object), Err(Invalid::Signature(_))));
    metadata.push(b'\n');
    let object = [metadata.as_slice(), BODY].concat();
    assert_eq!(open(&object).unwrap_err(), Invalid::Size);
}
