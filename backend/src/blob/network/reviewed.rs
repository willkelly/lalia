//! A reviewed original stays in the folder. Retain only hashes: one per
//! plaintext MiB and a Bao hash pair per ciphertext MiB. The two grids drift
//! apart because each General chunk adds a tag.

use super::*;
use bao_tree::{
    BaoTree, BlockSize, ChunkRanges, TreeNode,
    io::{
        outboard::PostOrderOutboard,
        sync::{Outboard, ReadAt, WriteAt, encode_ranges_validated, outboard_post_order},
    },
};
use blake3::{
    Hash,
    hazmat::{HasherExt, Mode, merge_subtrees_non_root},
};
use iroh_blobs::store::IROH_BLOCK_SIZE;
use std::{
    cell::{RefCell, RefMut},
    collections::BTreeMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Notify;

mod archive;
pub use archive::ReviewArchive;

const GROUP: BlockSize = BlockSize::from_chunk_log(10);
const GROUP_BYTES: u64 = GROUP.bytes() as u64;
const PLAIN: usize = GROUP.bytes();
const SEALED: usize = PLAIN + PLAIN / CHUNK * TAG;
const WIRE: usize = IROH_BLOCK_SIZE.bytes();
const INDEX_LIMIT: u64 = 4 * 1024;
const MEMORY_LIMIT: u64 = 1024 * 1024;
const HASH_BYTES: u64 = blake3::OUT_LEN as u64;

/// Keep one pool per scanner, including across rescans. Clones share a
/// 1 MiB budget for index tables (at most 4 KiB per source) and one lazy
/// anonymous file. Supply a private directory outside the watched tree.
#[derive(Clone)]
pub struct ReviewIndexes(Arc<RwLock<Arena>>, Arc<Notify>);

struct Arena {
    dir: PathBuf,
    available: u64,
    file: Option<File>,
    // Disjoint, nonadjacent holes, start -> exclusive end. Never infer
    // allocation from file length: a measurement may not have written yet.
    free: BTreeMap<u64, u64>,
    end: u64,
}

impl ReviewIndexes {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self(
            Arc::new(RwLock::new(Arena {
                dir: dir.into(),
                available: MEMORY_LIMIT,
                file: None,
                free: BTreeMap::new(),
                end: 0,
            })),
            Arc::default(),
        )
    }

    /// Wake the scanner to discard damaged measurements, even when no
    /// filesystem event occurred in the original folder.
    pub async fn damaged(&self) {
        self.1.notified().await;
    }

    /// Anonymous storage on the same profile drive for a scan's path index.
    pub fn scratch(&self) -> io::Result<File> {
        let dir = self.0.read().unwrap().dir.clone();
        anonymous(&dir)
    }

    /// Like [`ReviewedSource::measure`], charging the tables until the last
    /// reader drops the source. Spill failures are returned to the caller.
    pub fn measure(
        &self,
        source: File,
        size: u64,
        prior: Option<(&FileObject, [u8; 32])>,
        check: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<ReviewedSource> {
        self.measure_candidate(source, size, prior, check)?
            .ok_or_else(|| invalid("reviewed file changed"))
    }

    /// Only a completed first pass with a different plaintext digest can
    /// justify replacing an existing approval with a freshly keyed file.
    /// Disk errors and failed second-pass verification are never changes.
    pub fn measure_candidate(
        &self,
        source: File,
        size: u64,
        prior: Option<(&FileObject, [u8; 32])>,
        check: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Option<ReviewedSource>> {
        ReviewedSource::measure_with(source, size, prior, Some(self), check)
    }

    fn allocate(&self, count: u64, pairs: u64) -> io::Result<Data> {
        let bytes = pairs + count * HASH_BYTES;
        let mut arena = self.0.write().unwrap();
        if bytes <= INDEX_LIMIT && bytes <= arena.available {
            arena.available -= bytes;
            drop(arena);
            let credit = Credit {
                pool: self.clone(),
                bytes,
            };
            return Data::memory(count, Some(credit));
        }
        let start = arena.reserve(bytes)?;
        drop(arena);
        let extent = Extent {
            pool: self.clone(),
            start,
            tags: start + pairs,
            end: start + bytes,
        };
        let mut key = Zeroizing::new([0; 32]);
        SystemRandom::new()
            .fill(&mut *key)
            .map_err(|_| io::Error::other("cannot obtain secure randomness"))?;
        Ok(Data::Spill { extent, key })
    }

    // Lock only for individual positional operations, never across a
    // callback, an original-file read, or a complete measurement/transfer.
    fn write_at(&self, pos: u64, bytes: &[u8]) -> io::Result<()> {
        let mut arena = self.0.write().unwrap();
        arena.file.as_mut().unwrap().write_all_at(pos, bytes)
    }

    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let arena = self.0.read().unwrap();
        arena.file.as_ref().unwrap().read_at(pos, buf)
    }
}

fn anonymous(dir: &Path) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        let flags = OFlags::TMPFILE | OFlags::EXCL | OFlags::RDWR | OFlags::CLOEXEC;
        File::from(open(dir, flags, Mode::RUSR | Mode::WUSR)?)
    };
    #[cfg(not(target_os = "linux"))]
    let file = tempfile::tempfile_in(dir)?;
    // tempfile's fallback on filesystems without O_TMPFILE may
    // ignore an unlink error. Never put data in a named file.
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&file.metadata()?) != 0 {
        return Err(invalid("linked review index"));
    }
    Ok(file)
}

impl Arena {
    fn reserve(&mut self, bytes: u64) -> io::Result<u64> {
        if self.file.is_none() {
            self.file = Some(anonymous(&self.dir)?);
        }
        if let Some((&start, &end)) = self.free.iter().find(|&(&a, &b)| b - a >= bytes) {
            self.free.remove(&start);
            if start + bytes < end {
                self.free.insert(start + bytes, end);
            }
            return Ok(start);
        }
        let start = self.end;
        self.end = start
            .checked_add(bytes)
            .filter(|&end| end <= i64::MAX as u64)
            .ok_or_else(|| invalid("review index too large"))?;
        Ok(start)
    }

    fn release(&mut self, offset: u64, limit: u64) {
        let (mut start, mut end) = (offset, limit);
        if let Some((&prev, &until)) = self.free.range(..start).next_back()
            && until == start
        {
            self.free.remove(&prev);
            start = prev;
        }
        if let Some(next) = self.free.remove(&end) {
            end = next;
        }
        let file = self.file.as_ref().unwrap();
        if end == self.end {
            self.end = start;
            // Trimming is an optimization; the space is reusable even on
            // failure. Don't extend the file over an unwritten reservation.
            if start == 0 {
                if file.set_len(0).is_err() {
                    self.file = None;
                }
            } else if file.metadata().is_ok_and(|m| m.len() > start) {
                let _ = file.set_len(start);
            }
        } else {
            self.free.insert(start, end);
            // A long-running transfer may pin a later extent. Return whole
            // pages early where supported; reuse does not depend on this.
            #[cfg(target_os = "linux")]
            {
                use rustix::fs::{FallocateFlags, fallocate};
                // Only punch newly free whole pages, not an ever-growing
                // hole each time another adjacent source is dropped.
                const PAGE: u64 = 4096;
                let first = start.next_multiple_of(PAGE).max(offset / PAGE * PAGE);
                let last = (end / PAGE * PAGE).min(limit.next_multiple_of(PAGE));
                if first < last {
                    let flags = FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE;
                    let _ = fallocate(file, flags, first, last - first);
                }
            }
        }
    }
}

struct Credit {
    pool: ReviewIndexes,
    bytes: u64,
}

impl Drop for Credit {
    fn drop(&mut self) {
        self.pool.0.write().unwrap().available += self.bytes;
    }
}

struct Extent {
    pool: ReviewIndexes,
    start: u64,
    tags: u64,
    end: u64,
}

impl Extent {
    fn tag_pos(&self, block: u64) -> io::Result<u64> {
        if block >= (self.end - self.tags) / HASH_BYTES {
            return Err(invalid("invalid review block"));
        }
        Ok(self.tags + block * HASH_BYTES)
    }
}

impl Drop for Extent {
    fn drop(&mut self) {
        self.pool.0.write().unwrap().release(self.start, self.end);
    }
}

struct PairWriter {
    pool: ReviewIndexes,
    pos: u64,
    end: u64,
}

impl Write for PairWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.end - self.pos {
            return Err(invalid("review outboard too large"));
        }
        self.pool.write_at(self.pos, buf)?;
        self.pos += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(()) // All writes go directly to the file.
    }
}

/// The same General object can be served repeatedly, including after a
/// restart, without installing a blob or keeping the original open.
pub struct ReviewedSource {
    object: FileObject,
    digest: [u8; 32],
    outboard: PostOrderOutboard<Data>,
    damaged: AtomicBool,
}

enum Data {
    Memory {
        blocks: Vec<Hash>,
        pairs: Vec<u8>,
        _credit: Option<Credit>,
    },
    Spill {
        extent: Extent,
        key: Zeroizing<[u8; 32]>,
    },
    Archived(archive::Record),
}

// The outboard is untrusted: encode_ranges_validated checks every pair
// against the in-memory ciphertext root before sending it.
impl ReadAt for Data {
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Memory { pairs, .. } => pairs.read_at(pos, buf),
            Self::Archived(record) => record.read_at(pos, buf),
            Self::Spill { extent, .. } => {
                let remaining = (extent.tags - extent.start).saturating_sub(pos);
                if remaining == 0 {
                    return Ok(0);
                }
                let n = remaining.min(buf.len() as u64) as usize;
                extent.pool.read_at(extent.start + pos, &mut buf[..n])
            }
        }
    }
}

// Bao validation would be too late for the plaintext: seal must never
// reuse a nonce on different bytes. Keep a fresh, independent key in RAM
// for each measurement. A tag cannot move between blocks or measurements.
fn tag(key: &[u8; 32], block: u64, digest: Hash) -> Hash {
    blake3::Hasher::new_keyed(key)
        .update(&block.to_le_bytes())
        .update(digest.as_bytes())
        .finalize()
}

impl Data {
    fn memory(count: u64, credit: Option<Credit>) -> io::Result<Self> {
        let count = usize::try_from(count).map_err(|_| invalid("file index too large"))?;
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(count).map_err(io::Error::other)?;
        Ok(Self::Memory {
            blocks,
            pairs: Vec::new(),
            _credit: credit,
        })
    }

    fn record(&mut self, block: u64, digest: Hash) -> io::Result<()> {
        match self {
            Self::Archived(_) => return Err(invalid("immutable review record")),
            Self::Memory { blocks, .. } => blocks.push(digest),
            Self::Spill { extent, key } => {
                extent
                    .pool
                    .write_at(extent.tag_pos(block)?, tag(key, block, digest).as_bytes())?;
            }
        }
        Ok(())
    }

    fn verify(&self, block: u64, digest: Hash) -> io::Result<()> {
        let valid = match self {
            Self::Memory { blocks, .. } => blocks.get(block as usize) == Some(&digest),
            Self::Archived(record) => record.valid(block, digest)?,
            Self::Spill { extent, key } => {
                let mut stored = [0; blake3::OUT_LEN];
                let arena = extent.pool.0.read().unwrap();
                arena
                    .file
                    .as_ref()
                    .unwrap()
                    .read_exact_at(extent.tag_pos(block)?, &mut stored)?;
                tag(key, block, digest) == stored
            }
        };
        if !valid {
            return Err(invalid("reviewed file changed"));
        }
        Ok(())
    }
}

fn check_file(file: &File, size: u64) -> io::Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != size {
        return Err(invalid("reviewed file changed"));
    }
    Ok(())
}

impl ReviewedSource {
    /// Blocking. `prior` must be the object and plaintext digest from
    /// the same approval. Rebuild only after verifying the entire plaintext;
    /// recheck each block on the sealing pass just as during a transfer.
    /// `check` receives cumulative plaintext bytes across both passes
    /// (one file length for a fresh object, two when reusing an approval).
    /// Keeps the index in memory. Use [`ReviewIndexes`] for large originals.
    pub fn measure(
        source: File,
        size: u64,
        prior: Option<(&FileObject, [u8; 32])>,
        check: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::measure_with(source, size, prior, None, check)?
            .ok_or_else(|| invalid("reviewed file changed"))
    }

    /// One-off measurement in a private directory. For a collection of
    /// originals or repeated scans, share a [`ReviewIndexes`] instead.
    pub fn measure_in(
        dir: &Path,
        source: File,
        size: u64,
        prior: Option<(&FileObject, [u8; 32])>,
        check: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Self> {
        ReviewIndexes::new(dir).measure(source, size, prior, check)
    }

    fn measure_with(
        mut source: File,
        size: u64,
        prior: Option<(&FileObject, [u8; 32])>,
        indexes: Option<&ReviewIndexes>,
        check: &mut Check<'_>,
    ) -> io::Result<Option<Self>> {
        if size > FileObject::MAX_SIZE || prior.is_some_and(|(object, _)| object.size != size) {
            return Err(invalid("invalid reviewed file size"));
        }
        check_file(&source, size)?;
        let count = size.div_ceil(PLAIN as u64).max(1);
        let tree = BaoTree::new(FileObject::sealed_len(size).expect("bounded size"), GROUP);
        let mut data = match indexes {
            Some(pool) => pool.allocate(count, tree.outboard_size())?,
            None => Data::memory(count, None)?,
        };
        let mut hash = blake3::Hasher::new();
        let mut object = if let Some((object, digest)) = prior {
            source.rewind()?;
            let mut buffer = Zeroizing::new(vec![0; size.min(PLAIN as u64) as usize]);
            for block in 0..count {
                check(hash.count())?;
                let len = (size - hash.count()).min(PLAIN as u64) as usize;
                let plain = &mut buffer[..len];
                read_chunk(&mut source, plain)?;
                hash.update(plain);
                data.record(block, blake3::hash(plain))?;
            }
            eof(&mut source)?;
            if hash.finalize() != digest {
                return Ok(None);
            }
            object.clone()
        } else {
            fresh_object(size)?
        };

        let mut pairs = Vec::new();
        let mut output;
        let writer: &mut dyn Write = match &data {
            Data::Archived(_) => return Err(invalid("immutable review record")),
            Data::Memory { .. } => {
                let bytes = usize::try_from(tree.outboard_size())
                    .map_err(|_| invalid("file index too large"))?;
                pairs.try_reserve_exact(bytes).map_err(io::Error::other)?;
                &mut pairs
            }
            Data::Spill { extent, .. } => {
                output = PairWriter {
                    pool: extent.pool.clone(),
                    pos: extent.start,
                    end: extent.tags,
                };
                &mut output
            }
        };
        let index = if prior.is_some() {
            Index::Verify(&data)
        } else {
            Index::Record(&mut data, &mut hash)
        };
        let verified = if prior.is_some() { size } else { 0 };
        let mut progress = |n| check(verified + n);
        let stream = Ciphertext::new(&source, &object, index, &mut progress);
        let root = outboard_post_order(stream, tree, &mut *writer)?;
        writer.flush()?;
        if let Data::Memory { pairs: dest, .. } = &mut data {
            *dest = pairs;
        }
        check_file(&source, size)?;
        check(verified + size)?;
        if prior.is_some() && root != object.ciphertext {
            return Err(invalid("reviewed ciphertext mismatch"));
        }
        object.ciphertext = *root.as_bytes();
        Ok(Some(Self {
            object,
            digest: *hash.finalize().as_bytes(),
            outboard: PostOrderOutboard { tree, root, data },
            damaged: AtomicBool::new(false),
        }))
    }

    pub fn object(&self) -> &FileObject {
        &self.object
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub fn damaged(&self) -> bool {
        self.damaged.load(Ordering::Acquire)
            || matches!(&self.outboard.data, Data::Archived(record) if record.damaged())
    }

    pub(crate) fn encode(
        &self,
        file: File,
        ranges: &ChunkRanges,
        writer: impl Write,
        check: &mut Check<'_>,
    ) -> io::Result<()> {
        self.encode_ranges(file, ranges, writer, check)
            .inspect_err(|error| {
                if matches!(
                    error.kind(),
                    ErrorKind::InvalidData | ErrorKind::UnexpectedEof
                ) && !self.damaged.swap(true, Ordering::AcqRel)
                {
                    let pool = match &self.outboard.data {
                        Data::Archived(record) => return record.invalidate(),
                        Data::Spill { extent, .. } => &extent.pool,
                        Data::Memory {
                            _credit: Some(credit),
                            ..
                        } => &credit.pool,
                        Data::Memory { _credit: None, .. } => return,
                    };
                    pool.1.notify_one();
                }
            })
    }

    fn encode_ranges(
        &self,
        file: File,
        ranges: &ChunkRanges,
        writer: impl Write,
        check: &mut Check<'_>,
    ) -> io::Result<()> {
        check_file(&file, self.object.size)?;
        let stream = Ciphertext::new(
            &file,
            &self.object,
            Index::Verify(&self.outboard.data),
            check,
        );
        let wire = Wire {
            outboard: &self.outboard,
            window: RefCell::new(Window {
                stream,
                start: None,
                bytes: Vec::new(),
                pairs: vec![(Hash::from([0; 32]), Hash::from([0; 32])); PLAIN / WIRE],
            }),
        };
        encode_ranges_validated(&wire, &wire, ranges, writer)?;
        check_file(&file, self.object.size)
    }
}

enum Index<'a> {
    Record(&'a mut Data, &'a mut blake3::Hasher),
    Verify(&'a Data),
}

/// One block of General chunks. The only path to `seal` under a reused
/// key checks the exact buffer first, with no subsequent read of the file.
struct Ciphertext<'a> {
    source: &'a File,
    size: u64,
    key: LessSafeKey,
    index: Index<'a>,
    check: &'a mut Check<'a>,
    position: u64,
    block: Option<u64>,
    buffer: Zeroizing<Vec<u8>>,
}

impl<'a> Ciphertext<'a> {
    fn new(
        source: &'a File,
        object: &FileObject,
        index: Index<'a>,
        check: &'a mut Check<'a>,
    ) -> Self {
        Self {
            source,
            size: object.size,
            key: cipher(object),
            index,
            check,
            position: 0,
            block: None,
            buffer: Zeroizing::new(Vec::new()),
        }
    }

    fn load(&mut self, block: u64) -> io::Result<()> {
        self.block = None;
        let offset = block * PLAIN as u64;
        (self.check)(offset)?;
        let len = (self.size - offset).min(PLAIN as u64) as usize;
        let chunks = len.div_ceil(CHUNK).max(1);
        let padding = chunks * TAG;
        self.buffer.resize(len + padding, 0);
        let plain = &mut self.buffer[padding..];
        self.source.read_exact_at(offset, plain)?;
        let digest = blake3::hash(plain);
        match &mut self.index {
            Index::Record(blocks, hash) => {
                hash.update(plain);
                blocks.record(block, digest)?;
            }
            Index::Verify(blocks) => blocks.verify(block, digest)?,
        }
        // Slide each chunk left into the space reserved for tags. Its tag
        // ends at or before the first byte of the next unread chunk.
        let mut dest = 0;
        let mut src = padding;
        for chunk in chunks_from(self.size, offset / CHUNK as u64).take(chunks) {
            self.buffer.copy_within(src..src + chunk.0, dest);
            src += chunk.0;
            dest += seal(&self.key, chunk, &mut self.buffer[dest..])?.len();
        }
        self.block = Some(block);
        Ok(())
    }
}

impl Read for Ciphertext<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty()
            || self.position >= FileObject::sealed_len(self.size).expect("bounded size")
        {
            return Ok(0);
        }
        let block = self.position / SEALED as u64;
        if self.block != Some(block) {
            self.load(block)?;
        }
        let mut bytes = &self.buffer[(self.position % SEALED as u64) as usize..];
        let n = bytes.read(buf)?;
        self.position += n as u64;
        Ok(n)
    }

    // The default retries Interrupted, which here means user cancellation.
    fn read_exact(&mut self, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.read(buf)?;
            if n == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }
}

/// Expand just the current ciphertext MiB to Iroh's finer Bao tree. The
/// encoder validates every generated pair and leaf against the reviewed root.
struct Wire<'a> {
    outboard: &'a PostOrderOutboard<Data>,
    window: RefCell<Window<'a>>,
}

type Pair = (Hash, Hash);

struct Window<'a> {
    stream: Ciphertext<'a>,
    start: Option<u64>,
    bytes: Vec<u8>,
    pairs: Vec<Pair>,
}

impl<'a> Wire<'a> {
    fn window(&self, pos: u64) -> io::Result<RefMut<'_, Window<'a>>> {
        let start = pos - pos % GROUP_BYTES;
        let mut window = self.window.borrow_mut();
        if window.start != Some(start) {
            window.start = None;
            let Window {
                stream,
                bytes,
                pairs,
                ..
            } = &mut *window;
            stream.position = start;
            bytes.resize((self.tree().size() - start).min(GROUP_BYTES) as usize, 0);
            stream.read_exact(bytes)?;
            subtree(start, bytes, pairs);
            window.start = Some(start);
        }
        Ok(window)
    }
}

// Each internal node has a unique midpoint between two wire blocks. Use
// absolute input offsets for BLAKE3, including in the final short subtree.
fn subtree(start: u64, bytes: &[u8], pairs: &mut [Pair]) -> Hash {
    if bytes.len() <= WIRE {
        return blake3::Hasher::new()
            .set_input_offset(start)
            .update(bytes)
            .finalize_non_root()
            .into();
    }
    let split = bytes.len().next_power_of_two() / 2;
    let mid = start + split as u64;
    let left = subtree(start, &bytes[..split], pairs);
    let right = subtree(mid, &bytes[split..], pairs);
    pairs[(mid % GROUP_BYTES) as usize / WIRE] = (left, right);
    merge_subtrees_non_root(left.as_bytes(), right.as_bytes(), Mode::Hash).into()
}

impl Outboard for Wire<'_> {
    fn tree(&self) -> BaoTree {
        BaoTree::new(self.outboard.tree.size(), IROH_BLOCK_SIZE)
    }

    fn root(&self) -> Hash {
        self.outboard.root
    }

    fn load(&self, node: TreeNode) -> io::Result<Option<Pair>> {
        if let Some(pair) = self.outboard.load(node)? {
            return Ok(Some(pair));
        }
        let mid = node.mid().to_bytes();
        Ok(Some(
            self.window(mid)?.pairs[(mid % GROUP_BYTES) as usize / WIRE],
        ))
    }
}

impl ReadAt for Wire<'_> {
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if pos >= self.tree().size() || buf.is_empty() {
            return Ok(0);
        }
        let window = self.window(pos)?;
        (&window.bytes[(pos % GROUP_BYTES) as usize..]).read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bao_tree::ChunkNum;

    fn spill_pool(dir: &Path) -> ReviewIndexes {
        let pool = ReviewIndexes::new(dir);
        pool.0.write().unwrap().available = 0;
        pool
    }

    fn extent(source: &ReviewedSource) -> &Extent {
        let Data::Spill { extent, .. } = &source.outboard.data else {
            panic!("expected spilled index");
        };
        extent
    }

    fn spill_len(pool: &ReviewIndexes) -> io::Result<u64> {
        let arena = pool.0.read().unwrap();
        Ok(arena.file.as_ref().unwrap().metadata()?.len())
    }

    #[test]
    fn spill_starts_at_the_first_byte_over_the_table_limit() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = ReviewIndexes::new(dir.path());
        let file = NamedTempFile::new()?;
        // The last byte fitting in 43 ciphertext groups. The next byte
        // adds a Bao pair, taking the index from 4064 to 4128 bytes.
        let last = 43 * GROUP_BYTES - 43 * (SEALED - PLAIN) as u64;
        file.as_file().set_len(last)?;
        let small = pool.measure(file.reopen()?, last, None, &mut |_| Ok(()))?;
        assert!(matches!(small.outboard.data, Data::Memory { .. }));
        assert!(pool.0.read().unwrap().file.is_none());
        file.as_file().set_len(last + 1)?;
        let large = pool.measure(file.reopen()?, last + 1, None, &mut |_| Ok(()))?;
        assert_eq!(extent(&large).start, 0);
        assert_eq!(spill_len(&pool)?, 4128);
        drop(large);
        assert_eq!(spill_len(&pool)?, 0);
        Ok(())
    }

    #[test]
    fn memory_credit_is_shared_and_returned_on_drop_or_cancellation() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = ReviewIndexes::new(dir.path());
        let file = NamedTempFile::new()?;
        // Synthetic table sizes exercise equality at both limits.
        let mut held = Vec::new();
        for _ in 0..256 {
            held.push(pool.allocate(42, 43 * 64)?);
        }
        assert!(pool.0.read().unwrap().file.is_none());
        let overflow = pool
            .clone()
            .measure(file.reopen()?, 0, None, &mut |_| Ok(()))?;
        assert_eq!(extent(&overflow).end, HASH_BYTES);
        held.pop();
        let cancelled = pool.measure(file.reopen()?, 0, None, &mut |_| {
            Err(ErrorKind::Interrupted.into())
        });
        assert_eq!(cancelled.err().unwrap().kind(), ErrorKind::Interrupted);
        assert!(matches!(pool.allocate(42, 43 * 64)?, Data::Memory { .. }));
        drop(held);
        assert_eq!(pool.0.read().unwrap().available, MEMORY_LIMIT);
        Ok(())
    }

    #[test]
    fn spill_uses_only_the_requested_directory_and_cancels_cleanly() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("missing");
        let file = NamedTempFile::new()?;
        ReviewedSource::measure_in(&missing, file.reopen()?, 0, None, &mut |_| Ok(()))?;

        // Exercise the production threshold without reading a large file.
        let size = 4 * 1024 * GROUP_BYTES;
        file.as_file().set_len(size)?;
        let result = ReviewedSource::measure_in(&missing, file.reopen()?, size, None, &mut |_| {
            panic!("must open the spill before reading")
        });
        assert_eq!(result.err().unwrap().kind(), ErrorKind::NotFound);
        let mut progress = Vec::new();
        let result = ReviewedSource::measure_in(dir.path(), file.reopen()?, size, None, &mut |n| {
            progress.push(n);
            if n != 0 {
                assert_eq!(progress.len(), 2);
                return Err(ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(result.err().unwrap().kind(), ErrorKind::Interrupted);
        assert_eq!(progress, [0, GROUP_BYTES]);
        assert!(fs::read_dir(dir.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn cancelled_hole_splits_and_coalesces_while_a_reader_stays_live() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = spill_pool(dir.path());
        let file = NamedTempFile::new()?;
        let size = GROUP_BYTES + 1;
        file.as_file().set_len(size)?;
        let tiny = NamedTempFile::new()?;
        let small = || pool.measure(tiny.reopen()?, 0, None, &mut |_| Ok(()));
        let mut reader = None;
        let cancelled = pool.measure(file.reopen()?, size, None, &mut |n| {
            if n == size {
                // Allocate behind the pending measurement before it fails.
                reader = Some(small()?);
                return Err(ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(cancelled.err().unwrap().kind(), ErrorKind::Interrupted);
        let reader = reader.unwrap();
        assert_eq!(extent(&reader).start, 128);
        let pieces = [small()?, small()?, small()?, small()?];
        assert_eq!(pieces.each_ref().map(|s| extent(s).start), [0, 32, 64, 96]);
        let [a, b, c, d] = pieces;
        drop((a, c, b, d));
        for _ in 0..3 {
            let replacement = pool.measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
            assert_eq!(extent(&replacement).start, 0);
            assert_eq!(spill_len(&pool)?, 160);
            reader.encode(tiny.reopen()?, &ChunkRanges::all(), io::sink(), &mut |_| {
                Ok(())
            })?;
        }
        drop(reader);
        assert_eq!(spill_len(&pool)?, 0);
        Ok(())
    }

    #[test]
    fn rescanning_many_sources_reuses_space_around_pinned_readers() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = spill_pool(dir.path());
        let mut file = NamedTempFile::new()?;
        file.write_all(b"x")?;
        let measure = || pool.measure(file.reopen()?, 1, None, &mut |_| Ok(()));
        let first = measure()?;
        let mut middle = Vec::new();
        for _ in 0..3 {
            for _ in 0..512 {
                middle.push(measure()?);
            }
            let last = measure()?;
            assert_eq!(spill_len(&pool)?, 514 * HASH_BYTES);
            middle.clear();
            for reader in [&first, &last] {
                reader.encode(file.reopen()?, &ChunkRanges::all(), io::sink(), &mut |_| {
                    Ok(())
                })?;
            }
            drop(last);
            assert_eq!(spill_len(&pool)?, HASH_BYTES);
        }
        Ok(())
    }

    #[test]
    fn a_failed_first_tag_write_cannot_produce_a_fresh_object() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = spill_pool(dir.path());
        let source = NamedTempFile::new()?;
        source.as_file().set_len(1)?;
        // There are no Bao pairs for this file. The only write is the tag.
        let index = NamedTempFile::new_in(dir.path())?;
        pool.0.write().unwrap().file = Some(File::open(index.path())?);
        let result = pool.measure_candidate(source.reopen()?, 1, None, &mut |_| Ok(()));
        assert!(result.is_err());
        let retry = pool.measure(source.reopen()?, 1, None, &mut |_| Ok(()))?;
        assert_eq!(extent(&retry).start, 0);
        Ok(())
    }

    #[test]
    fn failed_pair_write_rejects_measurement_and_releases_extent() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let pool = spill_pool(dir.path());
        let file = NamedTempFile::new()?;
        let size = GROUP_BYTES + 1;
        file.as_file().set_len(size)?;
        let approved = ReviewedSource::measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
        let prior = Some((approved.object(), approved.digest()));
        // Let both tags reach disk, then make the same file read-only for
        // the second pass. Verification succeeds but the pair write fails.
        let temp = NamedTempFile::new_in(dir.path())?;
        let mut handle = File::open(temp.path())?;
        pool.0.write().unwrap().file = Some(temp.into_file());
        let mut progress = Vec::new();
        let result = pool.measure_candidate(file.reopen()?, size, prior, &mut |n| {
            progress.push(n);
            if n == size {
                let mut arena = pool.0.write().unwrap();
                std::mem::swap(arena.file.as_mut().unwrap(), &mut handle);
            }
            Ok(())
        });
        assert!(result.is_err());
        #[cfg(unix)]
        assert_eq!(
            result.err().unwrap().raw_os_error(),
            Some(rustix::io::Errno::BADF.raw_os_error())
        );
        assert_eq!(progress, [0, GROUP_BYTES, size, size + GROUP_BYTES]);
        pool.0.write().unwrap().file = Some(handle);
        let retry = pool.measure(file.reopen()?, size, prior, &mut |_| Ok(()))?;
        assert_eq!(extent(&retry).start, 0);
        assert_eq!(retry.object(), approved.object());
        Ok(())
    }

    #[test]
    fn spilled_indexes_match_memory_for_fresh_restart_and_seeks() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut file = NamedTempFile::new()?;
        for byte in 0..3 {
            file.write_all(&vec![byte; PLAIN])?;
        }
        file.write_all(b"tail")?;
        let size = file.as_file().metadata()?.len();
        let pool = spill_pool(dir.path());
        let fresh = pool.measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
        let prior = Some((fresh.object(), fresh.digest()));
        let memory = ReviewedSource::measure(file.reopen()?, size, prior, &mut |_| Ok(()))?;
        let restart = pool
            .clone()
            .measure(file.reopen()?, size, prior, &mut |_| Ok(()))?;
        let bytes = 3 * 64 + 4 * HASH_BYTES;
        assert_eq!(extent(&fresh).start, 0);
        assert_eq!(extent(&restart).start, bytes);
        assert_eq!(spill_len(&pool)?, 2 * bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let arena = pool.0.read().unwrap();
            assert_eq!(arena.file.as_ref().unwrap().metadata()?.nlink(), 0);
        }
        drop(pool);
        for source in [&fresh, &restart] {
            assert_eq!(source.object(), memory.object());
            assert_eq!(source.digest(), memory.digest());
            for offset in [3 * PLAIN, PLAIN + WIRE, 0] {
                let ranges = ChunkRanges::from(ChunkNum::full_chunks(offset as u64)..);
                let mut expected = Vec::new();
                memory.encode(file.reopen()?, &ranges, &mut expected, &mut |_| Ok(()))?;
                let mut actual = Vec::new();
                source.encode(file.reopen()?, &ranges, &mut actual, &mut |_| Ok(()))?;
                assert!(actual == expected, "offset {offset}");
            }
        }
        Ok(())
    }

    #[test]
    fn spilled_restart_rechecks_the_exact_bytes_before_reuse() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = NamedTempFile::new()?;
        let size = GROUP_BYTES + 1;
        file.as_file().set_len(size)?;
        let first = ReviewedSource::measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
        let prior = Some((first.object(), first.digest()));
        let pool = spill_pool(dir.path());
        for stop in [GROUP_BYTES, size + GROUP_BYTES] {
            let mut cancelled = false;
            let result = pool.measure(file.reopen()?, size, prior, &mut |n| {
                assert!(!cancelled);
                if n == stop {
                    cancelled = true;
                    return Err(ErrorKind::Interrupted.into());
                }
                Ok(())
            });
            assert_eq!(result.err().unwrap().kind(), ErrorKind::Interrupted);
            assert_eq!(spill_len(&pool)?, 0);
        }
        let mut progress = Vec::new();
        let result = pool.measure(file.reopen()?, size, prior, &mut |n| {
            progress.push(n);
            if n == size {
                file.reopen()?.write_all(b"!")?;
            }
            Ok(())
        });
        assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
        assert_eq!(progress, [0, GROUP_BYTES, size]);
        assert_eq!(spill_len(&pool)?, 0);
        assert!(fs::read_dir(dir.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn spilled_pairs_and_relocated_plaintext_tags_are_untrusted() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut file = NamedTempFile::new()?;
        file.write_all(&vec![1; PLAIN])?;
        let size = 2 * GROUP_BYTES;
        file.as_file().set_len(size)?;
        let pool = spill_pool(dir.path());
        let neighbor = pool.measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
        let source = pool.measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
        let start = extent(&source).tags;
        let mut index = pool.0.read().unwrap().file.as_ref().unwrap().try_clone()?;
        let mut check = |_| Ok(());
        let mut stream = Ciphertext::new(
            file.as_file(),
            source.object(),
            Index::Verify(&source.outboard.data),
            &mut check,
        );
        // The last pair in post-order is the root's children.
        let mut byte = [0];
        index.read_exact_at(start - 64, &mut byte)?;
        index.write_all_at(start - 64, &[byte[0] ^ 1])?;
        let mut sent = Vec::new();
        let result = source.encode(file.reopen()?, &ChunkRanges::all(), &mut sent, &mut |_| {
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
        assert!(sent.is_empty());
        assert!(source.damaged());
        assert!(!neighbor.damaged());
        index.write_all_at(start - 64, &byte)?;
        neighbor.encode(file.reopen()?, &ChunkRanges::all(), io::sink(), &mut |_| {
            Ok(())
        })?;

        // Neither a short read at the last pair nor an oversized offset
        // may expose tags or adjacent sources through the outboard.
        let pairs = start - extent(&source).start;
        let data = &source.outboard.data;
        assert_eq!(data.read_at(pairs - 1, &mut [0; 64])?, 1);
        assert_eq!(data.read_at(u64::MAX, &mut byte)?, 0);

        // Resume at the short final ciphertext group. With a damaged
        // second tag, only the validated root pair may be sent.
        let mut second = [0; blake3::OUT_LEN];
        index.read_exact_at(start + HASH_BYTES, &mut second)?;
        index.write_all_at(start + HASH_BYTES, &[second[0] ^ 1])?;
        let tail = ChunkRanges::from(ChunkNum::full_chunks(size)..);
        let result = source.encode(file.reopen()?, &tail, &mut sent, &mut |_| Ok(()));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
        let mut root_pair = [0; 64];
        index.read_exact_at(start - 64, &mut root_pair)?;
        assert_eq!(sent, root_pair);
        index.write_all_at(start + HASH_BYTES, &second)?;

        // Replace block zero AND its tag with block one's. Exercise the
        // sealing pass directly: refusal by Bao afterwards would be too late.
        file.reopen()?.write_all(&vec![0; PLAIN])?;
        index.write_all_at(start, &second)?;
        assert_eq!(stream.load(0).unwrap_err().kind(), ErrorKind::InvalidData);

        // Even a valid tag for the new bytes at this exact position from
        // another measurement must fail.
        let other = pool.measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
        let mut first = [0; blake3::OUT_LEN];
        index.read_exact_at(extent(&other).tags, &mut first)?;
        index.write_all_at(start, &first)?;
        assert_eq!(stream.load(0).unwrap_err().kind(), ErrorKind::InvalidData);
        index.set_len(start)?;
        assert_eq!(stream.load(0).unwrap_err().kind(), ErrorKind::UnexpectedEof);
        Ok(())
    }

    #[test]
    fn reviewed_ranges_match_standalone_general_ciphertext_and_proofs() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = BlobStore::open(dir.path())?;
        for len in [
            0,
            WIRE - TAG,
            CHUNK,
            PLAIN - PLAIN / CHUNK * TAG,
            PLAIN,
            PLAIN + 1,
            3 * PLAIN + 19 * WIRE,
            6 * PLAIN + 7,
        ] {
            let mut file = NamedTempFile::new()?;
            let bytes: Vec<_> = (0..len).map(|i| (i ^ (i >> 16)) as u8).collect();
            file.write_all(&bytes)?;
            let (import, object) =
                store.prepare_network_import(file.reopen()?, len as u64, None, &mut |_| Ok(()))?;
            let digest = *blake3::hash(&bytes).as_bytes();
            let reviewed = ReviewedSource::measure(
                file.reopen()?,
                object.size,
                Some((&object, digest)),
                &mut |_| Ok(()),
            )?;
            assert_eq!(reviewed.object(), &object);
            assert_eq!(reviewed.digest(), digest);
            let tree = BaoTree::new(import.blob.size, IROH_BLOCK_SIZE);
            let mut data = Vec::new();
            let root = outboard_post_order(import.import.file.reopen()?, tree, &mut data)?;
            let proof = PostOrderOutboard { tree, root, data };
            for offset in [0, WIRE, PLAIN, 2 * PLAIN + WIRE, len / WIRE * WIRE] {
                if offset as u64 >= tree.size() {
                    continue;
                }
                let ranges = ChunkRanges::from(ChunkNum::full_chunks(offset as u64)..);
                let mut expected = Vec::new();
                encode_ranges_validated(
                    import.import.file.as_file(),
                    &proof,
                    &ranges,
                    &mut expected,
                )?;
                let mut actual = Vec::new();
                reviewed.encode(file.reopen()?, &ranges, &mut actual, &mut |_| Ok(()))?;
                assert!(actual == expected, "{len}, {offset}");
            }
        }
        Ok(())
    }

    #[test]
    fn restart_checks_plaintext_before_and_during_key_reuse() -> io::Result<()> {
        let mut file = NamedTempFile::new()?;
        file.write_all(b"approved")?;
        let measure = || ReviewedSource::measure(file.reopen()?, 8, None, &mut |_| Ok(()));
        let first = measure()?;
        assert!(first.object().key != measure()?.object().key);
        assert_eq!(first.digest(), *blake3::hash(b"approved").as_bytes());
        let mut wrong_digest = first.digest();
        wrong_digest[0] ^= 1;
        let result = ReviewedSource::measure(
            file.reopen()?,
            8,
            Some((first.object(), wrong_digest)),
            &mut |_| Ok(()),
        );
        assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
        let prior = Some((first.object(), first.digest()));
        let mut changed = false;
        let result = ReviewedSource::measure(file.reopen()?, 8, prior, &mut |done| {
            if done == 8 && !changed {
                file.reopen()?.write_all(b"replaced")?;
                changed = true;
            }
            Ok(())
        });
        assert!(changed);
        assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
        let result = ReviewedSource::measure(file.reopen()?, 8, prior, &mut |_| Ok(()));
        assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
        file.reopen()?.write_all(b"approved")?;
        let mut wrong = first.object().clone();
        wrong.ciphertext[0] ^= 1;
        let result = ReviewedSource::measure(
            file.reopen()?,
            8,
            Some((&wrong, first.digest())),
            &mut |_| Ok(()),
        );
        assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
        Ok(())
    }

    #[test]
    fn in_place_change_withholds_the_whole_changed_block() -> io::Result<()> {
        let file = NamedTempFile::new()?;
        let size = 2 * PLAIN as u64;
        file.as_file().set_len(size)?;
        let reviewed = ReviewedSource::measure(file.reopen()?, size, None, &mut |_| Ok(()))?;
        let mut sent = Vec::new();
        let mut changed = false;
        let result = reviewed.encode(file.reopen()?, &ChunkRanges::all(), &mut sent, &mut |n| {
            if n == PLAIN as u64 {
                let mut writer = file.reopen()?;
                writer.seek(io::SeekFrom::End(-1))?;
                writer.write_all(b"!")?;
                changed = true;
            }
            Ok(())
        });
        assert!(changed);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
        // Exactly the first ciphertext group and some proofs: even the
        // unchanged prefix of the second plaintext block was withheld.
        assert!((PLAIN..PLAIN + WIRE).contains(&sent.len()));
        let result = reviewed.encode(file.reopen()?, &ChunkRanges::all(), io::sink(), &mut |_| {
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
        Ok(())
    }

    #[test]
    fn interrupted_measurement_is_not_retried_by_bao() -> io::Result<()> {
        let file = NamedTempFile::new()?;
        file.as_file().set_len(PLAIN as u64 + 1)?;
        let mut cancelled = false;
        let result = ReviewedSource::measure(file.reopen()?, PLAIN as u64 + 1, None, &mut |n| {
            assert!(!cancelled);
            if n != 0 {
                cancelled = true;
                return Err(ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(result.err().unwrap().kind(), ErrorKind::Interrupted);
        Ok(())
    }
}
