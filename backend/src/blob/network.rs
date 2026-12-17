//! The blob and all resumable offsets refer to ciphertext. Plaintext exists
//! in the user's originals, private open copies and exports.

use super::*;
use lalia_core::history::channel::FileObject;
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use zeroize::Zeroizing;

mod blocks;
mod reviewed;
pub use blocks::{MAX_PROOF, PLAY_BLOCK, PlayIndex, decode_block};
pub use reviewed::{ReviewArchive, ReviewIndexes, ReviewedSource};

const OPEN_PREFIX: &str = ".lalia-open-";
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
const DOMAIN: &[u8] = b"lalia/network/file\0";

/// Convert the authenticated file description to its opaque transport identity.
pub fn network_blob(file: &FileObject) -> io::Result<Blob> {
    Ok(Blob {
        id: BlobId::from_bytes(file.ciphertext),
        size: FileObject::sealed_len(file.size).ok_or_else(|| invalid("invalid file length"))?,
    })
}

fn cipher(file: &FileObject) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &file.key).expect("256-bit key"))
}

fn fresh_object(size: u64) -> io::Result<FileObject> {
    let mut object = FileObject {
        ciphertext: [0; 32],
        size,
        key: [0; 32],
    };
    SystemRandom::new()
        .fill(&mut object.key)
        .map_err(|_| io::Error::other("cannot obtain secure randomness"))?;
    Ok(object)
}

// Each offer gets a fresh key. Even an empty file authenticates chunk zero.
type Chunk = (usize, Nonce, Aad<[u8; DOMAIN.len() + 16]>);

fn chunks(size: u64) -> impl Iterator<Item = Chunk> {
    chunks_from(size, 0)
}

fn chunks_from(size: u64, first: u64) -> impl Iterator<Item = Chunk> {
    let mut aad = [0; DOMAIN.len() + 16];
    aad[..DOMAIN.len()].copy_from_slice(DOMAIN);
    aad[DOMAIN.len()..DOMAIN.len() + 8].copy_from_slice(&size.to_be_bytes());
    (first..size.div_ceil(CHUNK as u64).max(1)).map(move |index| {
        let len = (size - index * CHUNK as u64).min(CHUNK as u64) as usize;
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&index.to_be_bytes());
        aad[DOMAIN.len() + 8..].copy_from_slice(&index.to_be_bytes());
        (len, Nonce::assume_unique_for_key(nonce), Aad::from(aad))
    })
}

fn seal<'a>(
    key: &LessSafeKey,
    (len, nonce, aad): Chunk,
    buffer: &'a mut [u8],
) -> io::Result<&'a [u8]> {
    let tag = key
        .seal_in_place_separate_tag(nonce, aad, &mut buffer[..len])
        .map_err(|_| io::Error::other("cannot encrypt file"))?;
    buffer[len..len + TAG].copy_from_slice(tag.as_ref());
    Ok(&buffer[..len + TAG])
}

fn open_chunk<'a>(
    key: &LessSafeKey,
    (len, nonce, aad): Chunk,
    sealed: &'a mut [u8],
) -> io::Result<&'a [u8]> {
    key.open_in_place(nonce, aad, &mut sealed[..len + TAG])
        .map(|plain| &*plain)
        .map_err(|_| invalid("file authentication failed"))
}

fn read_chunk(source: &mut File, chunk: &mut [u8]) -> io::Result<()> {
    source.read_exact(chunk).map_err(|e| match e.kind() {
        ErrorKind::UnexpectedEof => invalid("truncated file"),
        _ => e,
    })
}

fn eof(source: &mut File) -> io::Result<()> {
    if source.read(&mut [0])? != 0 {
        return Err(invalid("trailing file data"));
    }
    Ok(())
}

impl BlobStore {
    pub(crate) fn prepare_network_import(
        &self,
        mut source: File,
        size: u64,
        expected: Option<Blob>,
        check: &mut Check<'_>,
    ) -> io::Result<(PreparedImport, FileObject)> {
        let mut object = fresh_object(size)?;
        let key = cipher(&object);
        let mut import = self.staging_file()?;
        let mut plaintext = expected.map(|blob| (blob, blake3::Hasher::new()));
        let mut chunks = chunks(size);
        let mut done = 0;
        let (root, outboard) = blocks::index_import(self, &object, |buffer| {
            let Some(chunk) = chunks.next() else {
                return Ok(0);
            };
            let len = chunk.0;
            check(done)?;
            read_chunk(&mut source, &mut buffer[..len])?;
            // Verify the exact bytes sealed, even if the file changes mid-read.
            if let Some((_, digest)) = &mut plaintext {
                digest.update(&buffer[..len]);
            }
            let sealed = seal(&key, chunk, buffer)?;
            import.file.write_all(sealed)?;
            done += len as u64;
            Ok(sealed.len())
        })?;
        eof(&mut source)?;
        if let Some((expected, digest)) = plaintext
            && (digest.count() != expected.size || BlobId(digest.finalize()) != expected.id)
        {
            return Err(invalid("blob content mismatch"));
        }
        object.ciphertext = *root.as_bytes();
        let blob = network_blob(&object)?;
        if done != size || import.file.as_file().metadata()?.len() != blob.size {
            return Err(invalid("invalid sealed length"));
        }
        let mut prepared = self.prepare_install(import, blob, &mut |_| check(size))?;
        prepared.outboard = outboard;
        Ok((prepared, object))
    }

    /// Call once at profile startup, before starting any local jobs. The
    /// profile owner serializes opens; each new open also retires its predecessor.
    pub fn reap_network_opens(&self) -> io::Result<()> {
        clean_temps(&self.dir, OPEN_PREFIX)?;
        sync_dir(&self.dir)
    }

    pub(crate) fn network_open_temp(&self) -> io::Result<NamedTempFile> {
        self.reap_network_opens()?;
        tempfile::Builder::new()
            .prefix(OPEN_PREFIX)
            .rand_bytes(RANDOM_CHARS)
            .tempfile_in(&self.dir)
    }

    /// Authenticate and decrypt a stored General file. Stage `output` privately
    /// and publish it only after success: cancellation, EOF or digest checks
    /// can fail even after the last plaintext byte has been written.
    /// `check` receives the plaintext byte count before each chunk and at
    /// completion. Returning an error cancels the operation.
    pub fn decrypt_network(
        &self,
        object: &FileObject,
        output: &mut impl Write,
        check: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        let source = self.open_sized(network_blob(object)?)?;
        decrypt(source, object, output, check)
    }
}

/// Never expose the output until the entire stream (including EOF and the
/// ciphertext digest) has passed. Verification without local use writes to sink.
pub(crate) fn decrypt(
    mut source: File,
    object: &FileObject,
    mut output: impl Write,
    check: &mut Check<'_>,
) -> io::Result<()> {
    let expected = network_blob(object)?;
    let key = cipher(object);
    let mut hash = blake3::Hasher::new();
    let mut buffer = Zeroizing::new(vec![0; CHUNK + TAG]);
    let mut done = 0;
    for chunk in chunks(object.size) {
        check(done)?;
        let sealed = &mut buffer[..chunk.0 + TAG];
        read_chunk(&mut source, sealed)?;
        hash.update(sealed);
        let plaintext = open_chunk(&key, chunk, sealed)?;
        output.write_all(plaintext)?;
        done += plaintext.len() as u64;
    }
    eof(&mut source)?;
    if done != object.size
        || hash.count() != expected.size
        || BlobId(hash.finalize()) != expected.id
    {
        return Err(invalid("file content mismatch"));
    }
    check(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interoperable_empty_and_final_chunks() {
        // Independent ChaCha20-Poly1305 vectors from Node/OpenSSL, key 00..1f.
        for (size, index, sealed, clear) in [
            (0, 0, "f4407fda8efb3b96a49d61769e12a40b", ""),
            (65539, 1, "083e1f6c9b24d9a9742a216f6545d12b1d5c4a", "abc"),
        ] {
            let file = FileObject {
                ciphertext: [0; 32],
                key: std::array::from_fn(|i| i as u8),
                size,
            };
            let (len, nonce, aad) = chunks(size).nth(index).unwrap();
            let mut bytes = hex::decode(sealed).unwrap();
            assert_eq!(len, clear.len());
            assert_eq!(
                cipher(&file).open_in_place(nonce, aad, &mut bytes).unwrap(),
                clear.as_bytes()
            );
        }
    }
}
