//! Random access to General ciphertext. A peer knows the file key and can
//! forge tags, so verify the Bao response against the signed root first.

use super::*;
use bao_tree::{
    BaoTree, ChunkNum, ChunkRanges,
    io::{
        BaoContentItem,
        outboard::PostOrderOutboard,
        sync::{DecodeResponseIter, encode_ranges_validated, outboard_post_order},
    },
};
use iroh_blobs::store::IROH_BLOCK_SIZE;

/// Plaintext bytes per playback request. Even an empty file has block zero.
pub const PLAY_BLOCK: u64 = 1 << 20;
const CHUNKS: usize = PLAY_BLOCK as usize / CHUNK;
const SEALED: u64 = PLAY_BLOCK + (CHUNKS * TAG) as u64;

const ROUNDED: usize = SEALED as usize + 2 * blake3::CHUNK_LEN;

/// Bao rounds both ends out to 1 KiB chunks. Even without grouping, the
/// visited tree has fewer branching parents than leaves, and at most two
/// single-child paths (the range boundaries), each shorter than 64 levels.
pub const MAX_PROOF: usize = ROUNDED + 64 * (ROUNDED.div_ceil(blake3::CHUNK_LEN) + 2 * 64);

fn tree(object: &FileObject) -> io::Result<BaoTree> {
    if object.size > FileObject::MAX_SIZE {
        return Err(invalid("invalid playback size"));
    }
    Ok(BaoTree::new(network_blob(object)?.size, IROH_BLOCK_SIZE))
}

struct Block {
    ranges: ChunkRanges,
    offset: u64,
    len: usize,
}

impl Block {
    fn new(tree: BaoTree, index: u64) -> io::Result<Self> {
        // Check before multiplying. Bao itself treats past-EOF queries as
        // requests for the last chunk, which isn't a valid playback seek.
        if index >= tree.size().div_ceil(SEALED) {
            return Err(invalid("invalid playback block"));
        }
        let offset = index * SEALED;
        let end = tree.size().min(offset + SEALED);
        Ok(Self {
            ranges: ChunkRanges::from(ChunkNum::full_chunks(offset)..ChunkNum::chunks(end)),
            offset,
            len: (end - offset) as usize,
        })
    }
}

// Bao uses read_exact, whose default implementation retries Interrupted.
// Here that error means the caller cancelled the entire indexing pass.
struct Input<F>(F);

impl<F: FnMut(&mut [u8]) -> io::Result<usize>> Read for Input<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (self.0)(buf)
    }

    fn read_exact(&mut self, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.read(buf)?;
            if n == 0 {
                return Err(invalid("truncated ciphertext"));
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }
}

/// Hash exactly the bytes written by the importer, keeping only one sealed
/// chunk between Bao reads. Single-block files don't need a persistent index.
pub(super) fn index_import(
    store: &BlobStore,
    object: &FileObject,
    mut next: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> io::Result<(blake3::Hash, Option<NamedTempFile>)> {
    let tree = tree(object)?;
    let mut buffer = Zeroizing::new(vec![0; CHUNK + TAG]);
    let mut pending = 0..0;
    let input = Input(|buf: &mut [u8]| {
        if pending.is_empty() {
            pending = 0..next(&mut buffer)?;
        }
        let n = (&buffer[pending.clone()]).read(buf)?;
        pending.start += n;
        Ok(n)
    });
    if object.size <= PLAY_BLOCK {
        return Ok((outboard_post_order(input, tree, io::sink())?, None));
    }
    let mut cache = store.staging_file()?;
    let root = build(input, tree, &mut cache.file)?;
    Ok((root, Some(cache.file)))
}

fn build(input: impl Read, tree: BaoTree, file: impl Write) -> io::Result<blake3::Hash> {
    let mut output = io::BufWriter::new(file);
    let root = outboard_post_order(input, tree, &mut output)?;
    output.flush()?;
    Ok(root)
}

/// Share across playback requests. Positioned reads use independent offsets;
/// the index retains a file handle to hash pairs only, never the file key.
pub struct PlayIndex(PostOrderOutboard<File>);

impl PlayIndex {
    /// Blocking. Reuse an import's sidecar or build one in a cancellable pass
    /// for downloaded or older blobs. Cached hashes are untrusted hints.
    pub fn new(
        store: &BlobStore,
        object: &FileObject,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        let check = || {
            if cancelled() {
                Err(io::Error::from(ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        };
        check()?;
        let tree = tree(object)?;
        let blob = network_blob(object)?;
        let mut source = store.open_sized(blob)?;
        let path = store.play_index_path(blob.id);
        let data = if path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == tree.outboard_size())
        {
            File::open(path)?
        } else {
            let mut cache = store.staging_file()?;
            let input = Input(|buf: &mut [u8]| {
                check()?;
                source.read(buf)
            });
            let root = build(input, tree, &mut cache.file)?;
            eof(&mut source)?;
            check()?;
            if root != object.ciphertext {
                return Err(invalid("file content mismatch"));
            }
            if object.size > PLAY_BLOCK {
                cache
                    .file
                    .persist(path)
                    .unwrap_or_else(|e| e.file.into_file())
            } else {
                cache.file.into_file()
            }
        };
        Ok(Self(PostOrderOutboard {
            tree,
            root: object.ciphertext.into(),
            data,
        }))
    }

    /// Produce a Bao range response without a size prefix. Validate both the
    /// sidecar and the requested file bytes before returning anything.
    pub fn encode(&self, store: &BlobStore, index: u64) -> io::Result<Vec<u8>> {
        let block = Block::new(self.0.tree, index)?;
        let file = store.open_sized(Blob {
            id: BlobId(self.0.root),
            size: self.0.tree.size(),
        })?;
        let mut proof = Vec::with_capacity(block.len + (MAX_PROOF - SEALED as usize));
        encode_ranges_validated(file, &self.0, &block.ranges, &mut proof)?;
        Ok(proof)
    }
}

/// Verify one complete response against the signed file description, then
/// open every General chunk with its absolute nonce and associated data.
pub fn decode_block(object: &FileObject, index: u64, mut proof: &[u8]) -> io::Result<Vec<u8>> {
    if proof.len() > MAX_PROOF {
        return Err(invalid("oversized playback proof"));
    }
    let tree = tree(object)?;
    let block = Block::new(tree, index)?;
    let mut offset = ChunkNum::full_chunks(block.offset).to_bytes();
    let skip = (block.offset - offset) as usize;
    let mut bytes = Zeroizing::new(Vec::with_capacity(proof.len()));
    let items = DecodeResponseIter::new(object.ciphertext.into(), tree, &mut proof, &block.ranges);
    for item in items {
        if let BaoContentItem::Leaf(leaf) = item.map_err(|_| invalid("invalid playback proof"))? {
            if leaf.offset != offset {
                return Err(invalid("invalid playback offset"));
            }
            bytes.extend_from_slice(&leaf.data);
            offset += leaf.data.len() as u64;
        }
    }
    if !proof.is_empty() || bytes.len() < skip + block.len {
        return Err(invalid("invalid playback proof length"));
    }
    // Trim the authenticated neighbouring bytes before decrypting. Slide
    // plaintext left over the leading padding and the tags as we go.
    let key = cipher(object);
    let mut src = skip;
    let mut dest = 0;
    for chunk in chunks_from(object.size, index * CHUNKS as u64).take(CHUNKS) {
        let len = open_chunk(&key, chunk, &mut bytes[src..])?.len();
        bytes.copy_within(src..src + len, dest);
        src += len + TAG;
        dest += len;
    }
    bytes.truncate(dest);
    Ok(std::mem::take(&mut *bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn import(store: &BlobStore, bytes: &[u8]) -> io::Result<FileObject> {
        let mut source = tempfile::tempfile()?;
        source.write_all(bytes)?;
        source.rewind()?;
        let (prepared, object) =
            store.prepare_network_import(source, bytes.len() as u64, None, &mut |_| Ok(()))?;
        store.publish_import(prepared)?;
        Ok(object)
    }

    #[test]
    fn seek_across_tag_drift_and_short_or_empty_tails() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = BlobStore::open(dir.path())?;
        let block = PLAY_BLOCK as usize;
        let bytes: Vec<_> = (0..5 * block + CHUNK + 1)
            .map(|i| (i ^ (i >> 16)) as u8)
            .collect();
        for size in [0, CHUNK, block, block + 1, bytes.len()] {
            let object = import(&store, &bytes[..size])?;
            let blob = network_blob(&object)?;
            store.verify(blob)?;
            assert_eq!(store.play_index_path(blob.id).exists(), size > block);
            let index = PlayIndex::new(&store, &object, || false)?;
            let count = size.div_ceil(block).max(1);
            for n in (0..count).rev() {
                let proof = index.encode(&store, n as u64)?;
                assert!(proof.len() <= MAX_PROOF);
                let decoded = decode_block(&object, n as u64, &proof)?;
                assert!(decoded == bytes[n * block..size.min((n + 1) * block)]);
            }
            for bad in [count as u64, u64::MAX] {
                assert!(index.encode(&store, bad).is_err());
                assert!(decode_block(&object, bad, &[]).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn reject_wrong_range_root_key_and_inexact_proofs() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = BlobStore::open(dir.path())?;
        let object = import(&store, &vec![9; 3 * PLAY_BLOCK as usize])?;
        let index = PlayIndex::new(&store, &object, || false)?;
        let mut proof = index.encode(&store, 1)?;
        assert!(decode_block(&object, 0, &proof).is_err());
        let mut wrong = object.clone();
        wrong.ciphertext[0] ^= 1;
        assert!(decode_block(&wrong, 1, &proof).is_err());
        let mut wrong = object.clone();
        wrong.key[0] ^= 1;
        assert!(decode_block(&wrong, 1, &proof).is_err());
        for i in [0, proof.len() / 2, proof.len() - 1] {
            proof[i] ^= 1;
            assert!(decode_block(&object, 1, &proof).is_err());
            proof[i] ^= 1;
        }
        assert!(decode_block(&object, 1, &proof[..proof.len() - 1]).is_err());
        proof.push(0);
        assert!(decode_block(&object, 1, &proof).is_err());
        Ok(())
    }

    #[test]
    fn valid_tags_cannot_replace_the_signed_root_or_vice_versa() -> io::Result<()> {
        // For a single Bao leaf the proof is just its ciphertext. Model a
        // key-holding recipient sealing different plaintext of the same size.
        let mut object = fresh_object(4)?;
        let encrypt = |bytes: &[u8]| -> io::Result<Vec<u8>> {
            let mut buf = vec![0; bytes.len() + TAG];
            buf[..bytes.len()].copy_from_slice(bytes);
            seal(&cipher(&object), chunks(4).next().unwrap(), &mut buf)?;
            Ok(buf)
        };
        let original = encrypt(b"good")?;
        let mut forged = encrypt(b"evil")?;
        object.ciphertext = *blake3::hash(&original).as_bytes();
        assert_eq!(decode_block(&object, 0, &original)?, b"good");
        assert!(decode_block(&object, 0, &forged).is_err());
        object.ciphertext = *blake3::hash(&forged).as_bytes();
        assert_eq!(decode_block(&object, 0, &forged)?, b"evil");
        forged[4] ^= 1;
        object.ciphertext = *blake3::hash(&forged).as_bytes();
        assert!(decode_block(&object, 0, &forged).is_err());
        Ok(())
    }

    #[test]
    fn reopening_reclaims_only_indexes_without_a_payload() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = BlobStore::open(dir.path())?;
        let object = import(&store, &vec![7; PLAY_BLOCK as usize + 1])?;
        let id = network_blob(&object)?.id;
        let index = store.play_index_path(id);
        let other = index.with_extension("keep");
        fs::write(&other, b"unrelated")?;
        BlobStore::open(dir.path())?;
        assert!(index.exists());
        fs::remove_file(dir.path().join(id.to_string()))?;
        BlobStore::open(dir.path())?;
        assert!(!index.exists());
        assert_eq!(fs::read(other)?, b"unrelated");
        Ok(())
    }

    #[test]
    fn reuse_sidecar_but_verify_each_read_and_cancel_cold_builds() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = BlobStore::open(dir.path())?;
        let object = import(&store, &vec![7; 3 * PLAY_BLOCK as usize])?;
        let blob = network_blob(&object)?;
        let cache = store.play_index_path(blob.id);
        fs::remove_file(&cache)?;
        let calls = Cell::new(0);
        let cancelled = PlayIndex::new(&store, &object, || {
            let n = calls.get();
            assert!(n <= 3, "retried cancellation");
            calls.set(n + 1);
            n == 3
        });
        assert_eq!(cancelled.err().unwrap().kind(), ErrorKind::Interrupted);
        assert!(!cache.exists());
        let index = PlayIndex::new(&store, &object, || false)?;
        assert!(cache.exists());
        let first = index.encode(&store, 0)?;
        let mut file = File::options()
            .read(true)
            .write(true)
            .open(store.dir.join(blob.id.to_string()))?;
        let mut last = [0];
        file.seek(io::SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        file.seek(io::SeekFrom::End(-1))?;
        file.write_all(&[!last[0]])?;
        assert!(index.encode(&store, 2).is_err());
        // No full-file reread on a warm open or seek to an intact range.
        let warm = PlayIndex::new(&store, &object, || false)?;
        assert!(warm.encode(&store, 0)? == first);
        let mut pairs = fs::read(&cache)?;
        *pairs.last_mut().unwrap() ^= 1;
        fs::write(cache, pairs)?;
        assert!(warm.encode(&store, 0).is_err());
        Ok(())
    }
}
