//! The measurement cache is separate from the review manifest. It keeps
//! two status bits per snapshot ordinal instead of another copy of each
//! path and object. A rescan first imports all unchanged measurements.
use super::*;
use std::sync::atomic::AtomicU64;

// Object, plaintext digest, outboard offset, verification key, AEAD tag.
const BODY: usize = 72 + 32 + 8 + 32;
const SLOT: usize = BODY + TAG;

/// One anonymous file per scan. The caller owns the matching immutable
/// path/stamp index. Only a completely written record can become readable.
/// A transfer pins its generation, never a chain of older generations.
pub struct ReviewArchive {
    reader: Arc<Reader>,
    writer: File,
    end: u64,
    occupied: Vec<u64>,
}

struct Reader {
    file: File,
    cipher: LessSafeKey,
    slots: usize,
    bad: Vec<AtomicU64>,
    damaged: AtomicBool,
    notify: Arc<Notify>,
}

fn key() -> io::Result<Zeroizing<[u8; 32]>> {
    let mut bytes = Zeroizing::new([0; 32]);
    SystemRandom::new()
        .fill(&mut *bytes)
        .map_err(|_| io::Error::other("cannot obtain secure randomness"))?;
    Ok(bytes)
}

fn nonce(i: usize) -> Nonce {
    let mut bytes = [0; 12];
    bytes[..8].copy_from_slice(&(i as u64).to_le_bytes());
    Nonce::assume_unique_for_key(bytes)
}

fn bit(i: usize) -> u64 {
    1 << (i % 64)
}

impl ReviewArchive {
    pub fn new(pool: &ReviewIndexes, slots: usize) -> io::Result<Self> {
        let end = u64::try_from(slots)
            .ok()
            .and_then(|n| n.checked_mul(SLOT as u64))
            .filter(|&n| n <= i64::MAX as u64)
            .ok_or(ErrorKind::FileTooLarge)?;
        let words = slots.div_ceil(64);
        let mut occupied = Vec::new();
        occupied
            .try_reserve_exact(words)
            .map_err(io::Error::other)?;
        occupied.resize(words, 0);
        let mut bad = Vec::new();
        bad.try_reserve_exact(words).map_err(io::Error::other)?;
        bad.resize_with(words, AtomicU64::default);
        let file = pool.scratch()?;
        let writer = file.try_clone()?;
        let cipher = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &*key()?).unwrap());
        Ok(Self {
            writer,
            end,
            occupied,
            reader: Arc::new(Reader {
                file,
                cipher,
                slots,
                bad,
                damaged: AtomicBool::new(false),
                notify: pool.1.clone(),
            }),
        })
    }

    /// Reserve the nonce before any fallible operation. Failed writes burn
    /// the slot too; a retry always builds a new generation with a fresh key.
    pub fn insert(
        &mut self,
        i: usize,
        source: &ReviewedSource,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        if i >= self.reader.slots || self.occupied[i / 64] & bit(i) != 0 {
            return Err(invalid("invalid review slot"));
        }
        self.occupied[i / 64] |= bit(i);
        self.write(i, source, cancelled).inspect_err(|_| {
            self.reader.bad[i / 64].fetch_or(bit(i), Ordering::Release);
        })
    }

    fn write(
        &mut self,
        i: usize,
        source: &ReviewedSource,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        let start = self.end;
        let object = source.object();
        let pairs = source.outboard.tree.outboard_size();
        let mut row = Zeroizing::new([0; SLOT]);
        row[..8].copy_from_slice(&object.size.to_le_bytes());
        row[8..40].copy_from_slice(&object.key);
        row[40..72].copy_from_slice(&object.ciphertext);
        row[72..104].copy_from_slice(&source.digest);
        row[104..112].copy_from_slice(&start.to_le_bytes());
        // One ciphertext group needs no pairs. Its only plaintext block
        // is already authenticated by the whole-file digest in this row.
        if pairs != 0 {
            let length = pairs + object.size.div_ceil(GROUP_BYTES) * HASH_BYTES;
            self.end = start
                .checked_add(length)
                .filter(|&n| n <= i64::MAX as u64)
                .ok_or(ErrorKind::FileTooLarge)?;
            let auth = &mut row[112..BODY];
            match &source.outboard.data {
                Data::Memory { blocks, pairs, .. } => {
                    let secret = key()?;
                    auth.copy_from_slice(&*secret);
                    self.writer.write_all_at(start, pairs)?;
                    let mut pos = start + pairs.len() as u64;
                    for (block, &digest) in blocks.iter().enumerate() {
                        if cancelled() {
                            return Err(ErrorKind::Interrupted.into());
                        }
                        self.writer
                            .write_all_at(pos, tag(&secret, block as u64, digest).as_bytes())?;
                        pos += HASH_BYTES;
                    }
                }
                Data::Spill { extent, key } => {
                    auth.copy_from_slice(&**key);
                    self.copy(length, &cancelled, |offset, buf| {
                        let arena = extent.pool.0.read().unwrap();
                        arena
                            .file
                            .as_ref()
                            .unwrap()
                            .read_exact_at(extent.start + offset, buf)
                    })?;
                }
                Data::Archived(record) => {
                    auth.copy_from_slice(&*record.key);
                    self.copy(length, &cancelled, |offset, buf| {
                        record.reader.file.read_exact_at(record.start + offset, buf)
                    })?;
                }
            }
        }
        if cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        if source.damaged() {
            return Err(invalid("damaged review source"));
        }
        let tag = self
            .reader
            .cipher
            .seal_in_place_separate_tag(nonce(i), Aad::empty(), &mut row[..BODY])
            .map_err(|_| invalid("cannot seal review record"))?;
        row[BODY..].copy_from_slice(tag.as_ref());
        self.writer.write_all_at(i as u64 * SLOT as u64, &*row)
    }

    fn copy(
        &mut self,
        length: u64,
        cancelled: &impl Fn() -> bool,
        read: impl Fn(u64, &mut [u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut buffer = vec![0; length.min(64 << 10) as usize];
        let mut pos = 0;
        while pos < length {
            if cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            let n = (length - pos).min(buffer.len() as u64) as usize;
            read(pos, &mut buffer[..n])?;
            self.writer
                .write_all_at(self.end - length + pos, &buffer[..n])?;
            pos += n as u64;
        }
        Ok(())
    }

    pub fn damaged(&self) -> bool {
        self.reader.damaged.load(Ordering::Acquire)
    }

    /// An old cache is only an optimization. A corrupt record requires
    /// measuring that original again against the independent approval.
    /// Never apply this fallback to a live request or to a new measurement.
    pub fn reusable(&self, i: usize) -> io::Result<Option<ReviewedSource>> {
        match self.get(i) {
            Err(e)
                if i < self.reader.slots
                    && matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof) =>
            {
                Ok(None)
            }
            result => result,
        }
    }

    /// Absent or previously invalidated measurements must be remeasured.
    /// Newly discovered damage aborts the operation and wakes the scanner.
    pub fn get(&self, i: usize) -> io::Result<Option<ReviewedSource>> {
        if i >= self.reader.slots {
            return Err(invalid("invalid review slot"));
        }
        if self.occupied[i / 64] & bit(i) == 0 || self.reader.bad(i) {
            return Ok(None);
        }
        self.read(i)
            .map(Some)
            .inspect_err(|_| self.reader.invalidate(i))
    }

    fn read(&self, i: usize) -> io::Result<ReviewedSource> {
        let mut row = Zeroizing::new([0; SLOT]);
        self.reader
            .file
            .read_exact_at(i as u64 * SLOT as u64, &mut *row)?;
        self.reader
            .cipher
            .open_in_place(nonce(i), Aad::empty(), &mut *row)
            .map_err(|_| invalid("damaged review record"))?;
        let object = FileObject {
            size: u64::from_le_bytes(row[..8].try_into().unwrap()),
            key: row[8..40].try_into().unwrap(),
            ciphertext: row[40..72].try_into().unwrap(),
        };
        let tree = BaoTree::new(
            FileObject::sealed_len(object.size).expect("measured size"),
            GROUP,
        );
        let root = Hash::from(object.ciphertext);
        let digest = row[72..104].try_into().unwrap();
        let data = Data::Archived(Record {
            reader: self.reader.clone(),
            i,
            start: u64::from_le_bytes(row[104..112].try_into().unwrap()),
            pairs: tree.outboard_size(),
            blocks: object.size.div_ceil(GROUP_BYTES).max(1),
            key: Zeroizing::new(if tree.outboard_size() == 0 {
                digest
            } else {
                row[112..BODY].try_into().unwrap()
            }),
        });
        Ok(ReviewedSource {
            object,
            digest,
            outboard: PostOrderOutboard { tree, root, data },
            damaged: AtomicBool::new(false),
        })
    }
}

impl Reader {
    fn bad(&self, i: usize) -> bool {
        self.bad[i / 64].load(Ordering::Acquire) & bit(i) != 0
    }

    fn invalidate(&self, i: usize) {
        self.bad[i / 64].fetch_or(bit(i), Ordering::Release);
        self.damaged.store(true, Ordering::Release);
        self.notify.notify_one();
    }
}

pub(super) struct Record {
    reader: Arc<Reader>,
    i: usize,
    start: u64,
    pairs: u64,
    blocks: u64,
    key: Zeroizing<[u8; 32]>,
}

impl Record {
    pub(super) fn damaged(&self) -> bool {
        self.reader.bad(self.i)
    }

    pub(super) fn invalidate(&self) {
        self.reader.invalidate(self.i);
    }

    pub(super) fn valid(&self, block: u64, digest: Hash) -> io::Result<bool> {
        if block >= self.blocks || self.damaged() {
            return Ok(false);
        }
        if self.pairs == 0 {
            return Ok(digest == *self.key);
        }
        let mut stored = [0; 32];
        self.reader
            .file
            .read_exact_at(self.start + self.pairs + block * HASH_BYTES, &mut stored)?;
        Ok(tag(&self.key, block, digest) == stored)
    }
}

impl ReadAt for Record {
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.pairs.saturating_sub(pos).min(buf.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        self.reader.file.read_at(self.start + pos, &mut buf[..n])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bao_tree::ChunkNum;

    fn encode(source: &ReviewedSource, file: &File, offset: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let ranges = ChunkRanges::from(ChunkNum::full_chunks(offset)..);
        source.encode(file.try_clone()?, &ranges, &mut bytes, &mut |_| Ok(()))?;
        Ok(bytes)
    }

    #[test]
    fn archived_proofs_survive_moves_rescans_and_retirement() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = ReviewIndexes::new(dir.path());
        let mut file = pool.scratch()?;
        file.write_all(&vec![7; 2 * PLAIN + 1])?;
        for size in [2 * GROUP_BYTES + 1, GROUP_BYTES, GROUP_BYTES - 256, 1, 0] {
            file.set_len(size)?;
            for allowance in [MEMORY_LIMIT, 0] {
                pool.0.write().unwrap().available = allowance;
                let measured = pool.measure(file.try_clone()?, size, None, &mut |_| Ok(()))?;
                let expected = encode(&measured, &file, 0)?;
                let mut old = ReviewArchive::new(&pool, 130)?;
                old.insert(129, &measured, || false)?;
                assert!(old.get(0)?.is_none());
                let mut new = ReviewArchive::new(&pool, 64)?;
                let first = old.get(129)?.unwrap();
                new.insert(0, &first, || false)?;
                drop(old);
                let second = new.get(0)?.unwrap();
                drop(new);
                for reader in [first, second] {
                    assert_eq!(reader.object(), measured.object());
                    assert_eq!(reader.digest(), measured.digest());
                    assert!(encode(&reader, &file, 0)? == expected);
                    if size > GROUP_BYTES {
                        assert!(
                            encode(&reader, &file, GROUP_BYTES)?
                                == encode(&measured, &file, GROUP_BYTES)?
                        );
                    }
                }
            }
        }
        assert!(dir.path().read_dir()?.next().is_none());
        Ok(())
    }

    #[test]
    fn slots_are_single_use_and_bound_to_position_and_generation() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = ReviewIndexes::new(dir.path());
        let file = pool.scratch()?;
        let source = pool.measure(file, 0, None, &mut |_| Ok(()))?;
        let mut first = ReviewArchive::new(&pool, 66)?;
        assert_eq!(
            first.insert(64, &source, || true).unwrap_err().kind(),
            ErrorKind::Interrupted
        );
        assert!(first.get(64)?.is_none());
        assert!(first.insert(64, &source, || false).is_err());
        assert!(first.insert(66, &source, || false).is_err());
        for i in [65, 0, 1] {
            first.insert(i, &source, || false)?;
        }
        assert!(first.insert(65, &source, || false).is_err());
        let mut second = ReviewArchive::new(&pool, 1)?;
        second.insert(0, &source, || false)?;
        let mut slot = [0; SLOT];
        first.writer.read_exact_at(0, &mut slot)?;
        first.writer.write_all_at(SLOT as u64, &slot)?;
        second.writer.write_all_at(0, &slot)?;
        let prior = first.get(65)?.unwrap();
        first.writer.set_len(66 * SLOT as u64 - 1)?;
        assert_eq!(
            first.get(65).err().unwrap().kind(),
            ErrorKind::UnexpectedEof
        );
        assert!(prior.damaged());
        for (table, i) in [(&first, 1), (&second, 0)] {
            assert_eq!(table.get(i).err().unwrap().kind(), ErrorKind::InvalidData);
            assert!(table.damaged());
            assert!(table.get(i)?.is_none());
        }
        assert!(!first.get(0)?.unwrap().damaged());
        assert!(first.reusable(66).is_err());
        let mut old = ReviewArchive::new(&pool, 3)?;
        for i in 0..3 {
            old.insert(i, &source, || false)?;
        }
        old.writer.write_all_at(SLOT as u64, &slot)?;
        old.writer.set_len(3 * SLOT as u64 - 1)?;
        assert!(old.reusable(1)?.is_none());
        assert!(old.reusable(2)?.is_none());
        assert_eq!(old.reusable(0)?.unwrap().object(), source.object());
        Ok(())
    }

    #[tokio::test]
    async fn corrupt_blocks_invalidate_only_their_own_slot_before_resealing() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = ReviewIndexes::new(dir.path());
        for size in [1, 2 * GROUP_BYTES] {
            let mut file = pool.scratch()?;
            file.write_all(b"x")?;
            file.set_len(size)?;
            let original = pool.measure(file.try_clone()?, size, None, &mut |_| Ok(()))?;
            let mut table = ReviewArchive::new(&pool, 3)?;
            for i in 0..3 {
                table.insert(i, &original, || false)?;
            }
            let reader = table.get(0)?.unwrap();
            let other = table.get(0)?.unwrap();
            file.write_all_at(0, &[0])?;
            if size > GROUP_BYTES {
                // Also move the second block's authentic tag over the first.
                let start = 3 * SLOT as u64 + original.outboard.tree.outboard_size();
                let mut tag = [0; 32];
                table.writer.read_exact_at(start + HASH_BYTES, &mut tag)?;
                table.writer.write_all_at(start, &tag)?;
            }
            let mut check = |_| Ok(());
            let mut stream = Ciphertext::new(
                &file,
                reader.object(),
                Index::Verify(&reader.outboard.data),
                &mut check,
            );
            assert_eq!(stream.load(0).unwrap_err().kind(), ErrorKind::InvalidData);
            assert_eq!(
                encode(&reader, &file, 0).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            tokio::select! {
                biased;
                () = pool.damaged() => (),
                _ = std::future::ready(()) => panic!("archived source did not wake the scanner"),
            }
            assert!(other.damaged());
            assert!(table.get(0)?.is_none());
            file.write_all_at(0, b"x")?;
            let good = table.get(1)?.unwrap();
            assert!(encode(&good, &file, 0)? == encode(&original, &file, 0)?);
            if size > GROUP_BYTES {
                let last = table.get(2)?.unwrap();
                let Data::Archived(record) = &last.outboard.data else {
                    panic!()
                };
                let root_pair = record.start + record.pairs - 64;
                let mut byte = [0];
                table.writer.read_exact_at(root_pair, &mut byte)?;
                table.writer.write_all_at(root_pair, &[byte[0] ^ 1])?;
                let mut sent = Vec::new();
                assert_eq!(
                    last.encode(
                        file.try_clone()?,
                        &ChunkRanges::all(),
                        &mut sent,
                        &mut |_| Ok(())
                    )
                    .unwrap_err()
                    .kind(),
                    ErrorKind::InvalidData
                );
                assert!(sent.is_empty());
                assert!(table.get(2)?.is_none());
            }
        }
        Ok(())
    }
}
