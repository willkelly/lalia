use super::package::{
    Invalid, MAX_LEN, Request, header, inspect, open, oversized, signed_header, valid_name,
};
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
fn signed_places_kinds_and_rights_are_independent() {
    let key = author();
    let declarations = "pane:jobs format:1:1,2 format:3:0,9 command:move answer cleanup";
    for extra in ["", " random", " post", " random post"] {
        let rights =
            format!("read-own save-on-press people presence channels unread argument{extra}");
        let text = signed_header(&key.publisher(), "board", declarations, &rights, BODY).unwrap();
        let file = signed(&key, &text, BODY);
        let request = inspect(&file).unwrap().request;
        assert_eq!(request.pane.as_deref(), Some("jobs"));
        assert_eq!(request.command.as_deref(), Some("move"));
        assert!(request.cleanup && request.rights.save);
        assert_eq!(request.rights.random, extra.contains("random"));
        assert_eq!(request.rights.post, extra.contains("post"));
        assert_eq!(request.formats[&1], [1, 2].into());
        assert_eq!(request.formats[&3], [0, 9].into());
        assert!(open(&file).is_err());
        for word in [
            " cleanup",
            " presence",
            " unread",
            ",2",
            " format:3:0,9",
            "move",
            "jobs",
        ] {
            let changed = text.replace(word, "");
            let object = [changed.as_bytes(), &file[text.len()..]].concat();
            assert!(matches!(inspect(&object), Err(Invalid::Signature(_))));
        }
    }
    let pane = Request::parse("pane:jobs", "random").unwrap();
    assert!(pane.rights.random && !pane.rights.save && !pane.cleanup);
    assert_eq!(
        Request::parse("card", "").unwrap().rights,
        Default::default()
    );
    assert!(Request::parse("card", "read-card share").is_ok());
}

#[test]
fn malformed_and_unknown_declarations_are_distinct_after_verification() {
    let key = author();
    let text = header(&key.publisher(), "test", BODY).unwrap();
    for (places, rights) in [
        ("pane:x", "presence"),
        ("pane:x", "unread"),
        ("pane:x", "mark"),
        ("pane:x", "read-own"),
        ("pane:x", "people people"),
        ("pane:x", "save-on-press"),
        ("pane:x cleanup", ""),
        ("pane:x pane:y", ""),
        ("beside beside", "shown-text"),
        ("answer", "argument"),
        ("answer command:x", "post"),
        ("command:x", ""),
        ("answer command:/x", ""),
        ("pane:x", "read-card"),
        ("pane:x", "argument"),
        ("pane:x format:0:1", ""),
        ("pane:x format:1:1,1", ""),
        ("pane:x format:01:1", ""),
        ("pane:x format:1:1 format:1:2", ""),
        ("pane:x format:1:4294967296", ""),
        ("pane:x format:1:", ""),
        ("pane:x", "people  channels"),
    ] {
        let bad = text
            .replace("beside", places)
            .replace("shown-text mark", rights);
        assert_eq!(
            inspect(&signed(&key, &bad, BODY)).unwrap_err(),
            Invalid::Header,
            "{bad}"
        );
    }
    for newer in [
        text.replace("beside", "composer"),
        text.replace("mark", "mark files"),
    ] {
        let mut file = signed(&key, &newer, BODY);
        assert_eq!(inspect(&file).unwrap_err(), Invalid::Newer);
        *file.last_mut().unwrap() ^= 1;
        assert_eq!(inspect(&file).unwrap_err(), Invalid::Newer);
        file.resize(MAX_LEN + 1, 0);
        assert_eq!(oversized(file.as_slice()).unwrap(), Invalid::Newer);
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
        good.replace("shown-text mark", "read+suppress"),
        good.replace("shown-text mark", "shown-text mark\nextra"),
        good.replace("beside", "other"),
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
        let text = format!("{publisher}\n{name}\nbeside\nshown-text mark\n{size}\n{hash}\n");
        let valid = size == 1 || size == limit;
        assert_eq!(header(&publisher, &name, &body).is_ok(), valid);
        assert_eq!(open(&signed(&key, &text, &body)).is_ok(), valid);
    }
    // The last byte of the signature must fit, even for a future place.
    let text = header(&publisher, &name, BODY).unwrap();
    let padding = 8192 - key.object(&text).len();
    for (extra, reason) in [(0, Invalid::Newer), (1, Invalid::Size)] {
        let padded = text.replace("beside", &format!("beside{}", "x".repeat(padding + extra)));
        let object = signed(&key, &padded, BODY);
        assert_eq!(open(&object).unwrap_err(), reason, "metadata overflow");
    }
}

#[hegel::test]
fn only_a_signed_header_can_announce_a_larger_component(tc: TestCase) {
    let key = author();
    let size = tc.draw(
        gs::integers::<usize>()
            .min_value(1048575)
            .max_value(1048578),
    );
    let text = header(&key.publisher(), "test", BODY)
        .unwrap()
        .replace("\n8\n", &format!("\n{size}\n"));
    let expected = if size > 1 << 20 {
        Invalid::Newer
    } else {
        Invalid::Size
    };
    let mut file = signed(&key, &text, &[]);
    assert_eq!(inspect(&file).unwrap_err(), expected, "cut component");
    file.resize(MAX_LEN + 1, 0);
    let mut input = file.as_slice();
    assert_eq!(oversized(&mut input).unwrap(), expected);
    assert_eq!(file.len() - input.len(), 8192);
    assert_eq!(inspect(&file).unwrap_err(), expected);
    file[key.publisher().len() + 1] = b'b';
    assert!(matches!(inspect(&file), Err(Invalid::Signature(_))));
    assert!(matches!(
        oversized(file.as_slice()),
        Ok(Invalid::Signature(_))
    ));
    let mut unsigned = text.into_bytes();
    unsigned.resize(MAX_LEN + 1, 0);
    assert_eq!(oversized(unsigned.as_slice()).unwrap(), Invalid::Size);
    assert_eq!(inspect(&unsigned).unwrap_err(), Invalid::Size);
}
