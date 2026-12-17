use super::*;
use crate::roster::Directory;

const NET: Id = [91; 32];
const SAFE: Id = [92; 32];

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn account(seed: u8, name: Option<&str>) -> Result<Account, Error> {
    Account::certify_named(
        NET,
        &key(seed),
        &[Device {
            incarnation: [seed; 32],
            endpoint: &key(seed + 20),
            signing_key: &key(seed + 40),
        }],
        name,
    )
}

#[test]
fn account_names_require_visible_words_separated_by_single_spaces() {
    let hidden = "\0\n\u{1b}\u{85}\u{a0}\u{ad}\u{34f}\u{61c}\u{115f}\u{1160}\
                  \u{200b}\u{200c}\u{200d}\u{200f}\u{2028}\u{202e}\u{2061}\u{2062}\
                  \u{2063}\u{2064}\u{2066}\u{2069}\u{2800}\u{3164}\u{fe00}\u{fe0f}\
                  \u{feff}\u{e0061}\u{e0100}";
    for hidden in hidden.chars() {
        assert!(!Account::valid_name(&format!("A{hidden}B")), "{hidden:?}");
    }
    for name in [
        "\u{301}\u{302}",
        "\u{301}A",
        "A \u{301}B",
        "A  B",
        "A ",
        " A",
        "❤️",
        "👩‍💻",
        &"é".repeat(65),
        &"\u{958}".repeat(22), // NFC expands each letter to six bytes.
    ] {
        assert!(!Account::valid_name(name), "{name:?}");
    }
    for name in ["مُحَمَّد", "सुमन", "李 明", "Надія 🌱", &"é".repeat(64)]
    {
        assert!(Account::valid_name(name), "{name:?}");
    }
    assert!(account(1, Some("A\u{200c}B")).is_err());
}

#[test]
fn canonical_equivalents_sign_the_same_name_without_merging_accounts() {
    let first = account(1, Some("Jose\u{301}")).unwrap();
    assert_eq!(first.record, account(1, Some("José")).unwrap().record);
    let second = account(2, Some("José")).unwrap();
    let a = first.verify(NET).unwrap();
    let b = second.verify(NET).unwrap();
    let (pin, directory) = Directory::genesis(NET, SAFE, &key(1), first).unwrap();
    let founder = directory.verify(&pin, pin.genesis).unwrap();
    let roster = founder.invite(&key(41), second).unwrap();
    assert_eq!(roster.display_name(&a), Some("José"));
    assert_eq!(roster.display_name(&b), Some("José"));
    assert!(!roster.same_account(&a, &b));
}

#[test]
fn independently_signed_claims_are_filtered_only_for_display() {
    let unnamed = account(1, None).unwrap();
    let record = signed::verify(&unnamed.record, &[unnamed.root], &[]).unwrap();
    for (claim, expected) in [
        (Text("A\u{202e}B".into()), None),
        (Text("A\u{2063}B".into()), None),
        (Text("A  B".into()), None),
        (Text("\u{301}".into()), None),
        (Bytes(b"Alice".to_vec()), None),
        (Text("Jose\u{301}".into()), Some("José")),
    ] {
        let mut fields = record.fields().unwrap().to_vec();
        let Some(Map(extensions)) = fields.last_mut() else {
            panic!("missing extension map");
        };
        extensions.push(("displayName".into(), claim));
        let wire = signed::sign("account", &fields, &[&key(1)]).unwrap();
        let id = signed::verify(&wire, &[unnamed.root], &[]).unwrap().id();
        let mut received = unnamed.clone();
        received.record = wire.clone();
        let (pin, directory) = Directory::genesis(NET, SAFE, &key(1), received).unwrap();
        let roster = directory.verify(&pin, pin.genesis).unwrap();
        assert_eq!(roster.active(&public(&key(21))).unwrap().account, id);
        assert_eq!(roster.display_name(&id), expected);
        assert_eq!(roster.directory().initial.record, wire);
    }
}
