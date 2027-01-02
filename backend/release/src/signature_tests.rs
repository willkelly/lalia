//! Every file that is wrong in one place is validly signed over its own content. So a check that is
//! missing cannot hide behind the failing signature.

use data_encoding::BASE64;
use ed25519_dalek::{Signer, SigningKey};
use hegel::TestCase;
use hegel::generators as gs;
use sha2::{Digest, Sha256, Sha512};

use crate::keys::{Key, string};
use crate::signature::{Refused, check, open};
use crate::{BadKeys, Keys};

const MANIFEST: &str = include_str!("../vectors/release.txt");
pub(crate) const PLAIN: &str = "ssh-ed25519";
pub(crate) const TOUCHED: &str = "sk-ssh-ed25519@openssh.com";

/// A key of `ssh-keygen` or a security key, played by software, and all that it writes.
#[derive(Clone)]
pub(crate) struct Signing {
    seed: u8,
    kind: &'static str,
    magic: &'static [u8],
    version: u32,
    application: &'static str,
    namespace: &'static str,
    reserved: &'static str,
    hash: &'static str,
    signature_kind: &'static str,
    flags: u8,
    behind: &'static [u8],
}

pub(crate) fn signing(kind: &'static str) -> Signing {
    Signing {
        seed: if kind == PLAIN { 1 } else { 2 },
        kind,
        magic: b"SSHSIG",
        version: 1,
        application: "ssh:lalia-release",
        namespace: "lalia-release",
        reserved: "",
        hash: "sha512",
        signature_kind: kind,
        flags: 1,
        behind: b"",
    }
}

impl Signing {
    fn key(&self) -> SigningKey {
        SigningKey::from_bytes(&[self.seed; 32])
    }

    fn blob(&self) -> Vec<u8> {
        let public = self.key().verifying_key();
        let mut blob = [string(self.kind.as_bytes()), string(public.as_bytes())].concat();
        if self.kind == TOUCHED {
            blob.extend(string(self.application.as_bytes()));
        }
        blob
    }

    pub(crate) fn publisher(&self) -> String {
        format!("{} {}", self.kind, BASE64.encode(&self.blob()))
    }

    pub(crate) fn seed(mut self, seed: u8) -> Self {
        self.seed = seed;
        self
    }

    pub(crate) fn namespace(mut self, name: &'static str) -> Self {
        self.namespace = name;
        self
    }

    fn line(&self) -> String {
        format!("{} test\n", self.publisher())
    }

    fn bytes(&self, manifest: &str) -> Vec<u8> {
        let hash = match self.hash {
            "sha256" => Sha256::digest(manifest).to_vec(),
            _ => Sha512::digest(manifest).to_vec(),
        };
        let fields = [
            string(self.namespace.as_bytes()),
            string(self.reserved.as_bytes()),
            string(self.hash.as_bytes()),
        ]
        .concat();
        let signed = [self.magic, &fields, &string(&hash)].concat();
        let mut signature = string(self.signature_kind.as_bytes());
        if self.kind == TOUCHED {
            let touch = [self.flags, 0, 0, 0, 9];
            let signed = [
                &Sha256::digest(self.application)[..],
                &touch,
                &Sha256::digest(&signed)[..],
            ]
            .concat();
            signature.extend(string(&self.key().sign(&signed).to_bytes()));
            signature.extend(touch);
        } else {
            signature.extend(string(&self.key().sign(&signed).to_bytes()));
        }
        [
            self.magic,
            &self.version.to_be_bytes(),
            &string(&self.blob()),
            &fields,
            &string(&signature),
            self.behind,
        ]
        .concat()
    }

    pub fn object(&self, manifest: &str) -> String {
        format!("{manifest}{}", armor(&self.bytes(manifest), 70))
    }
}

fn armor(bytes: &[u8], width: usize) -> String {
    let text = BASE64.encode(bytes);
    let lines: Vec<&str> = text
        .as_bytes()
        .chunks(width)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    format!(
        "-----BEGIN SSH SIGNATURE-----\n{}\n-----END SSH SIGNATURE-----\n",
        lines.join("\n")
    )
}

pub(crate) fn keys() -> Keys {
    let (plain, touched) = (signing(PLAIN).line(), signing(TOUCHED).line());
    Keys::read(&format!("keys 1\n{plain}{touched}")).unwrap()
}

fn refused(object: &str) -> Option<Refused> {
    open(object.as_bytes(), &keys()).err()
}

#[test]
fn both_kinds_of_keys_open_a_release() {
    for (kind, len) in [(PLAIN, 183), (TOUCHED, 239)] {
        let owner = signing(kind);
        assert_eq!(owner.bytes(MANIFEST).len(), len);
        let release = open(owner.object(MANIFEST).as_bytes(), &keys()).unwrap();
        assert_eq!(release.number, 7);
    }
    let with_pin = Signing {
        flags: 5,
        ..signing(TOUCHED)
    };
    assert_eq!(refused(&with_pin.object(MANIFEST)), None);
}

#[test]
fn each_rule_refuses_alone() {
    for kind in [PLAIN, TOUCHED] {
        let good = signing(kind);
        let other = if kind == PLAIN { TOUCHED } else { PLAIN };
        let wrong = [
            (
                Refused::Magic,
                Signing {
                    magic: b"SSHSIH",
                    ..good.clone()
                },
            ),
            (
                Refused::Version,
                Signing {
                    version: 0,
                    ..good.clone()
                },
            ),
            (
                Refused::Version,
                Signing {
                    version: 2,
                    ..good.clone()
                },
            ),
            (
                Refused::UnknownKey,
                Signing {
                    seed: 3,
                    ..good.clone()
                },
            ),
            (
                Refused::UnknownKey,
                Signing {
                    kind: other,
                    ..good.clone()
                },
            ),
            (
                Refused::Namespace,
                Signing {
                    namespace: "lalia-test",
                    ..good.clone()
                },
            ),
            (
                Refused::Reserved,
                Signing {
                    reserved: "x",
                    ..good.clone()
                },
            ),
            (
                Refused::Hash,
                Signing {
                    hash: "sha256",
                    ..good.clone()
                },
            ),
            (
                Refused::Kind,
                Signing {
                    signature_kind: other,
                    ..good.clone()
                },
            ),
            (
                Refused::Length,
                Signing {
                    behind: b"x",
                    ..good.clone()
                },
            ),
        ];
        for (rule, signing) in wrong {
            assert_eq!(refused(&signing.object(MANIFEST)), Some(rule), "{kind}");
        }
        // The kind of the signature is not signed itself, and here even its length is right.
        let mut renamed = good.bytes(MANIFEST);
        let at = renamed.len() - if kind == PLAIN { 69 } else { 74 };
        assert_eq!(renamed[at], kind.as_bytes()[kind.len() - 1]);
        renamed[at] ^= 1;
        let renamed = armor(&renamed, 70);
        assert_eq!(
            refused(&format!("{MANIFEST}{renamed}")),
            Some(Refused::Kind)
        );
        let short = good.bytes(MANIFEST);
        let short = armor(&short[..short.len() - 1], 70);
        assert_eq!(
            refused(&format!("{MANIFEST}{short}")),
            Some(Refused::Length)
        );
        let elsewhere = good.object(&MANIFEST.replace("number 7", "number 8"));
        let moved = elsewhere.replace("number 8", "number 7");
        assert_eq!(refused(&moved), Some(Refused::Signature));
        assert_eq!(refused(&good.object("number 7\n")), Some(Refused::Manifest));
    }
    let application = Signing {
        application: "ssh:",
        ..signing(TOUCHED)
    };
    assert_eq!(
        refused(&application.object(MANIFEST)),
        Some(Refused::UnknownKey)
    );
}

#[test]
fn a_security_key_must_have_been_touched() {
    for flags in (0..=u8::MAX).filter(|flags| ![1, 5].contains(flags)) {
        let signing = Signing {
            flags,
            ..signing(TOUCHED)
        };
        assert_eq!(refused(&signing.object(MANIFEST)), Some(Refused::NoTouch));
    }
}

/// The neutral point as a key: a lenient check lets this one signature pass for every text.
#[test]
fn a_weak_key_signs_nothing() {
    let mut neutral = [0; 32];
    neutral[0] = 1;
    let mut signature = [0x66; 64];
    signature[0] = 0x58;
    signature[32..].copy_from_slice(&neutral);
    let blob = [string(PLAIN.as_bytes()), string(&neutral)].concat();
    let line = format!("keys 1\n{PLAIN} {} weak\n", BASE64.encode(&blob));

    let mut bytes = signing(PLAIN).bytes(MANIFEST);
    let at = bytes.len() - 64;
    bytes[33..65].copy_from_slice(&neutral);
    bytes[at..].copy_from_slice(&signature);
    let object = format!("{MANIFEST}{}", armor(&bytes, 70));
    let keys = Keys::read(&line).unwrap();
    assert_eq!(open(object.as_bytes(), &keys), Err(Refused::Signature));
}

#[test]
fn there_is_one_text_for_each_signature() {
    let good = signing(PLAIN);
    let object = good.object(MANIFEST);
    let signature = &object[MANIFEST.len()..];
    let bytes = good.bytes(MANIFEST);
    let wrong = [
        (Refused::NoSignature, MANIFEST.to_owned()),
        (Refused::NoSignature, object.replace('\n', "\r\n")),
        (Refused::NoSignature, format!("{MANIFEST}later {signature}")),
        (Refused::Text, format!("{object}\n")),
        (Refused::Text, format!("{object}x")),
        (Refused::Text, format!("{object}{signature}")),
        (Refused::Text, object.trim_end().to_owned()),
        (Refused::Text, object.replace("-----END", "=\n-----END")),
        (Refused::Text, object.replace("-----END", "\n-----END")),
        (Refused::Text, format!("{MANIFEST}{}", armor(&bytes, 76))),
    ];
    for (rule, object) in wrong {
        assert_eq!(refused(&object), Some(rule), "{object}");
    }

    // The last letter before the `=` holds two bits that say nothing.
    let object = signing(TOUCHED).object(MANIFEST);
    let (start, end) = object.split_once("=\n-----END").unwrap();
    let (start, last) = start.split_at(start.len() - 1);
    let letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let last = letters.find(last).unwrap();
    assert_eq!(last % 4, 0);
    for loose in letters[last + 1..last + 4].chars() {
        let object = format!("{start}{loose}=\n-----END{end}");
        assert_eq!(refused(&object), Some(Refused::Text));
    }
}

#[test]
fn the_size_has_a_limit() {
    let object = |n: usize| {
        let fill = format!("{MANIFEST}later {}\n", "x".repeat(n));
        signing(PLAIN).object(&fill)
    };
    let most = 64 * 1024 - object(0).len();
    assert_eq!(refused(&object(most)), None);
    assert_eq!(refused(&object(most + 1)), Some(Refused::TooLarge));
}

/// The signature itself has no second form either, so not one byte can differ.
#[hegel::test]
fn no_damaged_object_opens(tc: TestCase) {
    let kind = if tc.draw(gs::booleans()) {
        PLAIN
    } else {
        TOUCHED
    };
    let mut object = signing(kind).object(MANIFEST).into_bytes();
    let at = tc.draw(gs::integers::<usize>().max_value(object.len() - 1));
    let byte = tc.draw(gs::integers::<u8>());
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => {
            tc.assume(object[at] != byte);
            object[at] = byte;
        }
        1 => object.truncate(at),
        2 => {
            object.remove(at);
        }
        _ => object.insert(at, byte),
    }
    assert!(open(&object, &keys()).is_err());
}

#[test]
fn files_of_ssh_keygen() {
    let line = include_str!("../vectors/offline.pub");
    let keys = Keys::read(&format!("keys 1\n{line}")).unwrap();
    let opened = |signature: &str| open(format!("{MANIFEST}{signature}").as_bytes(), &keys);
    assert_eq!(
        opened(include_str!("../vectors/offline.sig"))
            .unwrap()
            .number,
        7
    );
    assert_eq!(
        opened(include_str!("../vectors/offline-other-namespace.sig")),
        Err(Refused::Namespace)
    );
    assert_eq!(
        opened(include_str!("../vectors/offline-sha256.sig")),
        Err(Refused::Hash)
    );
}

#[test]
fn a_file_of_a_real_security_key() {
    let key = Key::read(include_str!("../vectors/openssh-sk.pub").trim_end()).unwrap();
    let one = std::slice::from_ref(&key);
    let signature = include_bytes!("../vectors/openssh-sk.sig");
    let data = include_bytes!("../vectors/openssh-signed-data.txt");
    assert_eq!(check(signature, data, one, "unittest"), Ok(()));
    assert_eq!(
        check(signature, b"other", one, "unittest"),
        Err(Refused::Signature)
    );
}

#[test]
fn a_wrong_list_of_keys_is_refused() {
    let line = signing(PLAIN).line();
    let foreign = Signing {
        application: "ssh:",
        ..signing(TOUCHED)
    }
    .line();
    let twice = format!("keys 1\n{line}{line}");
    let as_touched = Signing {
        seed: 1,
        ..signing(TOUCHED)
    }
    .line();
    let both = format!("keys 1\n{line}{as_touched}");
    let behind = |kind| {
        let blob = [signing(kind).blob(), b"x".to_vec()].concat();
        format!("keys 1\n{kind} {} test\n", BASE64.encode(&blob))
    };
    let (longer, longer_touched) = (behind(PLAIN), behind(TOUCHED));
    let wrong = [
        ("", "the first line must be `keys` and the generation"),
        (
            "keys 0\n",
            "the first line must be `keys` and the generation",
        ),
        (
            "keys 01\n",
            "the first line must be `keys` and the generation",
        ),
        (
            "keys +1\n",
            "the first line must be `keys` and the generation",
        ),
        ("keys 1\n", "there is none"),
        (
            "keys 1\nssh-rsa AAAA\n",
            "a line is no Ed25519 key of ssh-keygen",
        ),
        (
            "keys 1\nssh-ed25519 AAAA\n",
            "a line is no Ed25519 key of ssh-keygen",
        ),
        (twice.as_str(), "a key stands there twice"),
        (both.as_str(), "a key stands there twice"),
        (longer.as_str(), "a line is no Ed25519 key of ssh-keygen"),
        (
            longer_touched.as_str(),
            "a line is no Ed25519 key of ssh-keygen",
        ),
        (
            &format!("keys 1\n{foreign}"),
            "a security key was made for another application",
        ),
    ];
    for (text, why) in wrong {
        assert_eq!(Keys::read(text).err(), Some(BadKeys(why)));
    }
}
