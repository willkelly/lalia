use data_encoding::BASE64;
use ed25519_dalek::Signature;
use sha2::{Digest, Sha256, Sha512};

use crate::keys::{Key, Keys, string};
use crate::manifest::{MAX_LEN, Manifest};

const NAMESPACE: &str = "lalia-release";
const MAGIC: &[u8] = b"SSHSIG";
const BEGIN: &str = "-----BEGIN SSH SIGNATURE-----\n";
pub(crate) const END: &str = "-----END SSH SIGNATURE-----\n";

/// The first rule that an offered release breaks, in the order of the table in the design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    TooLarge,
    NoSignature,
    Text,
    Magic,
    Version,
    UnknownKey,
    Namespace,
    Reserved,
    Hash,
    Kind,
    Length,
    NoTouch,
    Signature,
    Manifest,
}

/// Reads a manifest with its signature behind it. No word of the manifest is looked at before
/// one of `keys` has signed all of it. How many signatures a release needs is known only here.
pub fn open(object: &[u8], keys: &Keys) -> Result<Manifest, Refused> {
    if object.len() > MAX_LEN {
        return Err(Refused::TooLarge);
    }
    let line = format!("\n{BEGIN}");
    let end = object
        .windows(line.len())
        .position(|bytes| bytes == line.as_bytes())
        .ok_or(Refused::NoSignature)?;
    let (manifest, signature) = object.split_at(end + 1);
    check(signature, manifest, &keys.keys, NAMESPACE)?;
    Manifest::read(manifest).map_err(|_| Refused::Manifest)
}

/// Checks a signature as `ssh-keygen -Y sign` writes it. All but the last bytes are fixed for each
/// key, so they are compared with what must stand there and never interpreted.
pub(crate) fn check(
    text: &[u8],
    message: &[u8],
    keys: &[Key],
    namespace: &str,
) -> Result<(), Refused> {
    let bytes = unwrap(text).ok_or(Refused::Text)?;
    let rest = expect(&bytes, MAGIC, Refused::Magic)?;
    let rest = expect(rest, &1u32.to_be_bytes(), Refused::Version)?;
    let (key, rest) = keys
        .iter()
        .find_map(|key| Some((key, rest.strip_prefix(string(&key.blob).as_slice())?)))
        .ok_or(Refused::UnknownKey)?;
    let rest = expect(rest, &string(namespace.as_bytes()), Refused::Namespace)?;
    let rest = expect(rest, &string(b""), Refused::Reserved)?;
    let rest = expect(rest, &string(b"sha512"), Refused::Hash)?;

    // Touch and counter of a security key stand behind its signature, inside the outer string.
    let extra = if key.application.is_some() { 5 } else { 0 };
    let kind = string(key.kind.as_bytes());
    let outer = u32::try_from(kind.len() + 4 + 64 + extra).expect("a short string");
    let head = [&outer.to_be_bytes(), &kind[..], &64u32.to_be_bytes()].concat();
    let rest = expect(rest, &head, Refused::Kind)?;
    let (signature, touch) = rest.split_first_chunk::<64>().ok_or(Refused::Length)?;
    if touch.len() != extra {
        return Err(Refused::Length);
    }

    let mut signed = [
        MAGIC,
        &string(namespace.as_bytes()),
        &string(b""),
        &string(b"sha512"),
        &string(&Sha512::digest(message)),
    ]
    .concat();
    if let Some(application) = &key.application {
        // 1 is touch, 4 is a PIN as well.
        if !matches!(touch[0], 1 | 5) {
            return Err(Refused::NoTouch);
        }
        signed = [
            &Sha256::digest(application)[..],
            touch,
            &Sha256::digest(&signed)[..],
        ]
        .concat();
    }
    key.key
        .verify_strict(&signed, &Signature::from_bytes(signature))
        .map_err(|_| Refused::Signature)
}

fn expect<'a>(bytes: &'a [u8], start: &[u8], refused: Refused) -> Result<&'a [u8], Refused> {
    bytes.strip_prefix(start).ok_or(refused)
}

/// The bytes in the text. There is exactly one text for them, so they are written again and compared.
fn unwrap(text: &[u8]) -> Option<Vec<u8>> {
    let body = text
        .strip_prefix(BEGIN.as_bytes())?
        .strip_suffix(END.as_bytes())?;
    let body: Vec<u8> = body.iter().copied().filter(|byte| *byte != b'\n').collect();
    let bytes = BASE64.decode(&body).ok()?;
    let mut again = BEGIN.as_bytes().to_vec();
    for line in BASE64.encode(&bytes).as_bytes().chunks(70) {
        again.extend(line);
        again.push(b'\n');
    }
    again.extend(END.as_bytes());
    (again == text).then_some(bytes)
}
