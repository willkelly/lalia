//! Offline recovery of one Iroh identity. The code is a fresh, single-use
//! encryption key, never a password or a value derived from the identity.

use std::{
    ffi::OsStr,
    fs,
    io::{self, IsTerminal, Read, Write},
    path::Path,
};

use iroh::SecretKey;
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use zeroize::Zeroizing;

// AAD: label and 96-bit nonce. Encrypt the endpoint and seed together.
// Earlier archives carry the endpoint between label and nonce in the AAD.
const LABEL: &[u8] = b"lalia/identity+endpoint/aes-256-gcm\0";
const LEGACY: &[u8] = b"lalia/identity/aes-256-gcm\0";
const NONCE_LEN: usize = 12;
const PAYLOAD: usize = NONCE_LEN + 32 + 32 + 16;
const SIZE: usize = LABEL.len() + PAYLOAD;
const INVALID: &str = "code does not match or archive damaged";
const RANDOM_ERROR: &str = "cannot obtain secure randomness";

fn cipher(code: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, code).expect("256-bit key"))
}

fn seal(key: &SecretKey, code: &[u8; 32]) -> Result<Vec<u8>, &'static str> {
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| RANDOM_ERROR)?;
    let mut archive = [LABEL, &nonce].concat();
    let mut body = Zeroizing::new(Vec::with_capacity(80));
    body.extend_from_slice(key.public().as_bytes());
    let seed = Zeroizing::new(key.to_bytes());
    body.extend_from_slice(&seed[..]);
    cipher(code)
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(&archive),
            &mut *body,
        )
        .map_err(|_| "cannot encrypt identity")?;
    archive.extend_from_slice(&body);
    Ok(archive)
}

fn open(archive: &mut [u8], code: &[u8; 32]) -> Result<SecretKey, &'static str> {
    let (label, metadata) = if archive.starts_with(LABEL) {
        (LABEL, LABEL.len())
    } else if archive.starts_with(LEGACY) {
        (LEGACY, LEGACY.len() + 32)
    } else {
        return Err("not a Lalia identity archive or unsupported kind");
    };
    if archive.len() != label.len() + PAYLOAD {
        return Err(INVALID);
    }
    let (header, body) = archive.split_at_mut(metadata + NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(&header[metadata..]).map_err(|_| INVALID)?;
    let plaintext = cipher(code)
        .open_in_place(nonce, Aad::from(&*header), body)
        .map_err(|_| INVALID)?;
    let (endpoint, seed) = if label == LEGACY {
        (&header[LEGACY.len()..metadata], &*plaintext)
    } else {
        plaintext.split_at(32)
    };
    let key = SecretKey::from_bytes(seed.try_into().map_err(|_| INVALID)?);
    if key.public().as_bytes() != endpoint {
        return Err(INVALID);
    }
    Ok(key)
}

type ResultOfRecovery = Result<(), Box<dyn std::error::Error>>;

fn export(dir: &Path, path: &Path, mut output: impl Write) -> ResultOfRecovery {
    let key = super::existing_identity(dir)
        .map_err(|e| format!("cannot read profile identity in {}: {e}", dir.display()))?;
    let mut code = Zeroizing::new([0; 32]);
    SystemRandom::new()
        .fill(&mut code[..])
        .map_err(|_| RANDOM_ERROR)?;
    let file = super::stage(path, &seal(&key, &code)?)
        .map_err(|e| format!("cannot stage archive at {}: {e}", path.display()))?;
    // Don't emit a code for an occupied path, including a dangling symlink.
    // persist_noclobber also guards against a concurrent creator.
    match path.symlink_metadata() {
        Ok(_) => return Err(format!("archive already exists: {}", path.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot check archive path {}: {e}", path.display()).into()),
    }
    let mut line = Zeroizing::new([b'\n'; 65]);
    hex::encode_to_slice(&code[..], &mut line[..64])?;
    output
        .write_all(&line[..])
        .and_then(|()| output.flush())
        .map_err(|e| format!("cannot write recovery code to stdout: {e}"))?;
    super::publish(path, file)
        .map_err(|e| format!("cannot publish archive at {}: {e}", path.display()))?;
    Ok(())
}

fn restore(dir: &Path, path: &Path) -> ResultOfRecovery {
    let mut archive = Zeroizing::new(Vec::with_capacity(SIZE + 1));
    let limit = u64::try_from(SIZE + 1)?;
    fs::File::open(path)
        .and_then(|file| file.take(limit).read_to_end(&mut archive))
        .map_err(|e| format!("cannot read archive {}: {e}", path.display()))?;
    let mut input = Zeroizing::new(Vec::with_capacity(67));
    io::stdin()
        .take(67)
        .read_to_end(&mut input)
        .map_err(|e| format!("cannot read recovery code from stdin: {e}"))?;
    let text = input
        .strip_suffix(b"\r\n")
        .or_else(|| input.strip_suffix(b"\n"))
        .unwrap_or(&input);
    let mut code = Zeroizing::new([0; 32]);
    hex::decode_to_slice(text, &mut code[..]).map_err(|_| "recovery code must be 64 hex digits")?;
    let key = open(&mut archive, &code)?;
    let mut profile = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut profile, 0o700);
    profile
        .recursive(true)
        .create(dir)
        .map_err(|e| format!("cannot create profile {}: {e}", dir.display()))?;
    match super::install_identity(dir, &key) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Err("this profile already has an identity".into())
        }
        Err(e) => Err(format!("cannot install identity in {}: {e}", dir.display()).into()),
    }
}

pub(super) fn run(dir: &Path, operation: &OsStr, path: &Path) -> ResultOfRecovery {
    match operation.to_str() {
        Some("export") if io::stdout().is_terminal() => {
            Err("pipe or redirect the recovery code from stdout to private storage".into())
        }
        Some("export") => export(dir, path, io::stdout().lock()),
        Some("restore") if io::stdin().is_terminal() => {
            Err("pipe or redirect the recovery code to stdin to avoid echo".into())
        }
        Some("restore") => restore(dir, path),
        _ => Err("expected recovery export or restore".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    #[hegel::test]
    fn only_the_matching_code_and_intact_archive_recover_the_endpoint(tc: TestCase) {
        let bytes = || {
            tc.draw(gs::binary().min_size(32).max_size(32))
                .try_into()
                .unwrap()
        };
        let key = SecretKey::from_bytes(&bytes());
        let code = bytes();
        let archive = seal(&key, &code).unwrap();
        assert!(!archive.windows(32).any(|w| w == key.public().as_bytes()));
        assert_eq!(
            open(&mut archive.clone(), &code).unwrap().public(),
            key.public()
        );

        let mut wrong = code;
        let bit = 1 << tc.draw(gs::integers::<u8>().max_value(7));
        wrong[tc.draw(gs::integers::<usize>().max_value(31))] ^= bit;
        assert!(open(&mut archive.clone(), &wrong).is_err());
        let index = tc.draw(gs::integers::<usize>().max_value(SIZE - 1));
        assert!(open(&mut archive[..index].to_vec(), &code).is_err());
        let mut damaged = archive;
        damaged[index] ^= bit;
        assert!(open(&mut damaged, &code).is_err());
    }

    #[test]
    fn legacy_archives_still_require_the_authenticated_endpoint_to_match() {
        let archive = [
            LEGACY,
            SecretKey::from_bytes(&[1; 32]).public().as_bytes(),
            &[0; 12],
        ]
        .concat();
        for byte in [1, 2] {
            let code = [byte + 2; 32];
            let mut body = vec![byte; 32];
            cipher(&code)
                .seal_in_place_append_tag(
                    Nonce::assume_unique_for_key([0; 12]),
                    Aad::from(&archive),
                    &mut body,
                )
                .unwrap();
            let mut copy = archive.clone();
            copy.extend(body);
            assert_eq!(open(&mut copy, &code).is_ok(), byte == 1);
        }
    }

    #[test]
    fn failed_code_flush_discards_the_staged_archive() {
        let root = tempfile::tempdir().unwrap();
        let identity = root.path().join("identity");
        fs::write(&identity, [42; 32]).unwrap();
        // Buffer the entire line so only the flush hits the read-only file.
        let output = io::BufWriter::new(fs::File::open(identity).unwrap());
        let err = export(root.path(), &root.path().join("backup"), output).unwrap_err();
        assert!(err.to_string().contains("stdout"));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
