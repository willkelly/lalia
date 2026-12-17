//! The watched scan's immutable, component-ordered path table. Sort bounded
//! runs into one anonymous file per pass. The reader trusts only the in-memory
//! run boundaries and blocks authenticated for this pass and position.
use super::{Stamp, disk};
use lalia::blob::network::ReviewIndexes;
use std::{
    cmp::Ordering,
    fs::File,
    io::{self, ErrorKind, Write},
    os::unix::fs::FileExt,
    sync::Arc,
};
use zeroize::Zeroizing;

const CHUNK: usize = 1 << 20;
const FAN_IN: usize = 8;
const BLOCK: usize = 16 << 10;
const TAG: usize = blake3::OUT_LEN;
const HEADER: usize = 8; // first ordinal, end of rows, count
const MAX_BLOCKS: usize = 1 << 18; // 4 GiB per pass

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Mark {
    Directory(disk::Stamp),
    File(Stamp),
}

type Row = (String, Mark);

fn order(a: &str, b: &str) -> Ordering {
    a.split('/').cmp(b.split('/'))
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

#[derive(Clone)]
pub(super) enum Index {
    Memory(Vec<Row>),
    Disk(Arc<Sorted>),
}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Memory(rows) => f.debug_tuple("Memory").field(&rows.len()).finish(),
            Self::Disk(sorted) => f.debug_tuple("Disk").field(&sorted.run).finish(),
        }
    }
}

impl Index {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Memory(rows) => rows.len(),
            Self::Disk(sorted) => sorted.run.rows,
        }
    }

    pub(super) fn find(&self, path: &str) -> io::Result<Option<(usize, Mark)>> {
        match self {
            Self::Memory(rows) => Ok(rows
                .binary_search_by(|r| order(&r.0, path))
                .ok()
                .map(|i| (i, rows[i].1))),
            Self::Disk(sorted) => sorted.find(path),
        }
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = io::Result<Row>> + '_ {
        let (memory, mut cursor) = match self {
            Self::Memory(rows) => (rows.as_slice(), None),
            Self::Disk(sorted) => (&[][..], Some(Cursor::new(&sorted.pass, sorted.run))),
        };
        memory
            .iter()
            .cloned()
            .map(Ok)
            .chain(std::iter::from_fn(move || {
                let row = cursor.as_mut()?.next();
                if !matches!(row, Ok(Some(_))) {
                    cursor = None;
                }
                row.transpose()
            }))
    }
}

#[derive(Default)]
pub(super) struct Builder {
    pending: Vec<Row>,
    bytes: usize,
    pass: Option<Pass>,
    runs: Vec<Run>,
}

impl Builder {
    pub(super) fn push(
        &mut self,
        scratch: &ReviewIndexes,
        path: String,
        mark: Mark,
    ) -> io::Result<()> {
        self.bytes += path.len() + size_of::<Row>();
        self.pending.push((path, mark));
        if self.bytes >= CHUNK {
            self.flush(scratch)?;
        }
        Ok(())
    }

    fn sort(&mut self) -> io::Result<()> {
        self.pending.sort_unstable_by(|a, b| order(&a.0, &b.0));
        if self.pending.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(invalid());
        }
        Ok(())
    }

    fn flush(&mut self, scratch: &ReviewIndexes) -> io::Result<()> {
        self.sort()?;
        if self.pass.is_none() {
            self.pass = Some(Pass::new(scratch)?);
        }
        let mut writer = Writer::new(self.pass.as_mut().unwrap(), None);
        for row in self.pending.drain(..) {
            writer.push(row)?;
        }
        self.runs.push(writer.finish()?);
        self.bytes = 0;
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        scratch: &ReviewIndexes,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Index> {
        if self.pass.is_none() {
            self.sort()?;
            return Ok(Index::Memory(self.pending));
        }
        let (pass, runs) = self.reduce(scratch, &cancelled)?;
        let mut keys = Keys::default();
        let mut next = Pass::new(scratch)?;
        let mut writer = Writer::new(&mut next, Some(&mut keys));
        pass.merge(&runs, &cancelled, |row| writer.push(row))?;
        let run = writer.finish()?;
        Ok(Index::Disk(Arc::new(Sorted {
            pass: next,
            run,
            keys,
        })))
    }

    // A recheck need not write the final pass. Compare every occurrence
    // with the original sequential cursor, including end-of-input on both.
    pub(super) fn verify(
        mut self,
        scratch: &ReviewIndexes,
        expected: &Index,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        debug_assert!(match expected {
            Index::Memory(rows) => rows.is_sorted_by(|a, b| order(&a.0, &b.0).is_lt()),
            Index::Disk(_) => true,
        });
        let mut rows = expected.rows();
        let mut check = |row| {
            if rows.next().transpose()? != Some(row) {
                return Err(invalid());
            }
            Ok(())
        };
        if self.pass.is_none() {
            self.sort()?;
            for row in self.pending {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                check(row)?;
            }
        } else {
            let (pass, runs) = self.reduce(scratch, &cancelled)?;
            pass.merge(&runs, &cancelled, check)?;
        }
        if rows.next().transpose()?.is_some() {
            return Err(invalid());
        }
        Ok(())
    }

    fn reduce(
        mut self,
        scratch: &ReviewIndexes,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<(Pass, Vec<Run>)> {
        if !self.pending.is_empty() {
            self.flush(scratch)?;
        }
        let mut pass = self.pass.unwrap();
        let mut runs = self.runs;
        while runs.len() > FAN_IN {
            let mut next = Pass::new(scratch)?;
            let mut merged = Vec::new();
            for group in runs.chunks(FAN_IN) {
                let mut writer = Writer::new(&mut next, None);
                pass.merge(group, cancelled, |row| writer.push(row))?;
                merged.push(writer.finish()?);
            }
            runs = merged;
            pass = next;
        }
        Ok((pass, runs))
    }
}

struct Pass {
    file: File,
    key: Zeroizing<[u8; 32]>,
    blocks: usize,
}

impl Pass {
    fn merge(
        &self,
        group: &[Run],
        cancelled: &impl Fn() -> bool,
        mut emit: impl FnMut(Row) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut cursors = group
            .iter()
            .map(|&r| Cursor::new(self, r))
            .collect::<Vec<_>>();
        let mut heads = cursors
            .iter_mut()
            .map(Cursor::next)
            .collect::<io::Result<Vec<_>>>()?;
        while let Some((i, _)) = heads
            .iter()
            .enumerate()
            .filter_map(|(i, row)| row.as_ref().map(|r| (i, &r.0)))
            .min_by(|a, b| order(a.1, b.1))
        {
            if cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            emit(heads[i].take().unwrap())?;
            heads[i] = cursors[i].next()?;
        }
        Ok(())
    }

    fn new(scratch: &ReviewIndexes) -> io::Result<Self> {
        Ok(Self {
            file: scratch.scratch()?,
            key: Zeroizing::new(rand::random()),
            blocks: 0,
        })
    }

    fn tag(&self, block: usize, data: &[u8]) -> blake3::Hash {
        blake3::Hasher::new_keyed(&self.key)
            .update(&block.to_le_bytes())
            .update(data)
            .finalize()
    }

    fn read<'a>(&self, block: usize, buffer: &'a mut [u8]) -> io::Result<Page<'a>> {
        self.file.read_exact_at(buffer, (block * BLOCK) as u64)?;
        let (data, tag) = buffer.split_at(BLOCK - TAG);
        if self.tag(block, data).as_bytes() != tag {
            return Err(invalid());
        }
        let first = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
        let end = usize::from(u16::from_le_bytes(data[4..6].try_into().unwrap()));
        let count = usize::from(u16::from_le_bytes(data[6..HEADER].try_into().unwrap()));
        if count == 0 || end <= HEADER || end + count * 2 > data.len() {
            return Err(invalid());
        }
        Ok(Page {
            data,
            first,
            end,
            count,
        })
    }
}

// The offset table is covered by the block tag. Binary search avoids
// deserializing hundreds of unrelated stamps for each watched file.
struct Page<'a> {
    data: &'a [u8],
    first: usize,
    end: usize,
    count: usize,
}

impl Page<'_> {
    fn row(&self, i: usize) -> io::Result<(&str, Mark)> {
        let pos = self.end + 2 * i;
        let offset = usize::from(u16::from_le_bytes(
            self.data[pos..pos + 2].try_into().unwrap(),
        ));
        take(&mut self.data.get(offset..self.end).ok_or_else(invalid)?)
    }

    fn find(&self, path: &str) -> io::Result<Option<(usize, Mark)>> {
        let (mut low, mut high) = (0, self.count);
        while low < high {
            let mid = (low + high) / 2;
            let (key, mark) = self.row(mid)?;
            match order(key, path) {
                Ordering::Equal => return Ok(Some((self.first + mid, mark))),
                Ordering::Greater => high = mid,
                Ordering::Less => low = mid + 1,
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug)]
struct Run {
    start: usize,
    end: usize,
    rows: usize,
}

struct Writer<'a> {
    pass: &'a mut Pass,
    keys: Option<&'a mut Keys>,
    run: Run,
    block: Vec<u8>,
    offsets: Vec<u8>,
    prior: Option<String>,
}

impl<'a> Writer<'a> {
    fn new(pass: &'a mut Pass, keys: Option<&'a mut Keys>) -> Self {
        let run = Run {
            start: pass.blocks,
            end: pass.blocks,
            rows: 0,
        };
        Self {
            pass,
            keys,
            run,
            block: Vec::with_capacity(BLOCK),
            offsets: Vec::new(),
            prior: None,
        }
    }

    fn push(&mut self, (path, mark): Row) -> io::Result<()> {
        if self
            .prior
            .as_ref()
            .is_some_and(|p| !order(p, &path).is_lt())
        {
            return Err(invalid());
        }
        let row = postcard::to_stdvec(&(&path, mark)).map_err(|_| invalid())?;
        if row.len() > BLOCK - HEADER - TAG - 2 {
            return Err(invalid());
        }
        if self.block.len() + row.len() + self.offsets.len() + 2 > BLOCK - TAG {
            self.flush()?;
        }
        if self.block.is_empty() {
            if let Some(keys) = &mut self.keys {
                keys.push(self.pass.blocks, &path);
            }
            let index = u32::try_from(self.run.rows).map_err(|_| invalid())?;
            self.block.extend(index.to_le_bytes());
            self.block.resize(HEADER, 0);
        }
        self.offsets.extend((self.block.len() as u16).to_le_bytes());
        self.block.extend(row);
        self.prior = Some(path);
        self.run.rows += 1;
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.pass.blocks >= MAX_BLOCKS {
            return Err(ErrorKind::FileTooLarge.into());
        }
        let used = self.block.len() as u16;
        self.block[4..6].copy_from_slice(&used.to_le_bytes());
        self.block[6..HEADER].copy_from_slice(&((self.offsets.len() / 2) as u16).to_le_bytes());
        self.block.append(&mut self.offsets);
        self.block.resize(BLOCK - TAG, 0);
        let tag = self.pass.tag(self.pass.blocks, &self.block);
        self.block.extend(tag.as_bytes());
        self.pass.file.write_all(&self.block)?;
        self.pass.blocks += 1;
        self.block.clear();
        Ok(())
    }

    fn finish(mut self) -> io::Result<Run> {
        if self.block.is_empty() {
            return Err(invalid());
        }
        self.flush()?;
        self.run.end = self.pass.blocks;
        Ok(self.run)
    }
}

fn take<'a>(input: &mut &'a [u8]) -> io::Result<(&'a str, Mark)> {
    let (row, rest) = postcard::take_from_bytes(input).map_err(|_| invalid())?;
    *input = rest;
    Ok(row)
}

struct Cursor<'a> {
    pass: &'a Pass,
    run: Run,
    read: usize,
    buffer: Vec<u8>,
    start: usize,
    end: usize,
}

impl<'a> Cursor<'a> {
    fn new(pass: &'a Pass, run: Run) -> Self {
        Self {
            pass,
            run,
            read: 0,
            buffer: vec![0; BLOCK],
            start: 0,
            end: 0,
        }
    }

    fn next(&mut self) -> io::Result<Option<Row>> {
        if self.start == self.end {
            if self.run.start == self.run.end {
                return if self.read == self.run.rows {
                    Ok(None)
                } else {
                    Err(invalid())
                };
            }
            let page = self.pass.read(self.run.start, &mut self.buffer)?;
            if page.first != self.read {
                return Err(invalid());
            }
            self.run.start += 1;
            self.start = HEADER;
            self.end = page.end;
        }
        let mut input = &self.buffer[self.start..self.end];
        let (path, mark) = take(&mut input)?;
        self.start = self.end - input.len();
        self.read += 1;
        Ok(Some((path.into(), mark)))
    }
}

// Keep a bounded sample of the first key of each block. On a wide or
// deep tree, binary search the gaps directly in the authenticated file
// (at most shift + 1 block reads). Rechecks stream the files in order.
#[derive(Default)]
struct Keys {
    first: Vec<String>,
    bytes: usize,
    shift: u32,
}

impl Keys {
    fn push(&mut self, block: usize, path: &str) {
        if block.is_multiple_of(1 << self.shift) {
            self.first.push(path.into());
            self.bytes += path.len() + size_of::<String>();
            while self.bytes > CHUNK {
                self.shift += 1;
                self.first = std::mem::take(&mut self.first)
                    .into_iter()
                    .step_by(2)
                    .collect();
                self.bytes = self
                    .first
                    .iter()
                    .map(|p| p.len() + size_of::<String>())
                    .sum();
            }
        }
    }
}

pub(super) struct Sorted {
    pass: Pass,
    run: Run,
    keys: Keys,
}

impl Sorted {
    fn find(&self, path: &str) -> io::Result<Option<(usize, Mark)>> {
        let i = self.keys.first.partition_point(|p| !order(p, path).is_gt());
        if i == 0 {
            return Ok(None);
        }
        let mut low = (i - 1) << self.keys.shift;
        let mut high = self.run.end.min(i << self.keys.shift);
        let mut buffer = vec![0; BLOCK];
        while low + 1 < high {
            let mid = (low + high) / 2;
            let page = self.pass.read(mid, &mut buffer)?;
            if order(page.row(0)?.0, path).is_gt() {
                high = mid;
            } else {
                low = mid;
            }
        }
        self.pass.read(low, &mut buffer)?.find(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn a_repeated_directory_entry_cannot_stand_in_for_an_alias() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let scratch = ReviewIndexes::new(profile.path());
        let mark = Mark::Directory(disk::stamp(&File::open(profile.path())?).unwrap());
        let observed = |names: &str, spill| -> io::Result<Builder> {
            let mut builder = Builder::default();
            for name in names.chars() {
                builder.push(&scratch, name.into(), mark)?;
                if spill {
                    builder.flush(&scratch)?;
                }
            }
            Ok(builder)
        };
        // Unordered readdir, including a duplicate in a different run,
        // a missing tail, an extra tail and an equally long substitution.
        for spill in [false, true] {
            let expected = observed("dcba", spill)?.finish(&scratch, || false)?;
            observed("bcda", spill)?.verify(&scratch, &expected, || false)?;
            for names in ["acba", "abc", "bcd", "edcba", "ebca"] {
                assert_eq!(
                    observed(names, spill)?
                        .verify(&scratch, &expected, || false)
                        .unwrap_err()
                        .kind(),
                    ErrorKind::InvalidData
                );
            }
        }
        Ok(())
    }

    #[test]
    fn bounded_merge_and_sparse_search_preserve_every_path_and_stamp() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let scratch = ReviewIndexes::new(profile.path());
        let stamp = disk::stamp(&File::open(profile.path())?).unwrap();
        let dir = Mark::Directory(stamp);
        let mut builder = Builder::default();
        // Each row takes a full block. Exercise several sparse search gaps,
        // more than one merge level, and all 32 subdirectory levels.
        let prefix = format!("{}/", "x".repeat(255)).repeat(32);
        let path = |i| format!("{prefix}{i:04}{}", "z".repeat(251));
        let file = |size| {
            Mark::File(Stamp {
                identity: stamp,
                size,
            })
        };
        for i in (0..400).rev() {
            builder.push(&scratch, path(i), file(i))?;
            if i % 32 == 0 {
                builder.flush(&scratch)?;
            }
        }
        let names = ["", "a", "a/é", "a!", "e\u{301}", "é"];
        for name in names.iter().rev() {
            builder.push(&scratch, name.to_string(), dir)?;
        }
        let index = builder.finish(&scratch, || false)?;
        let Index::Disk(sorted) = &index else {
            panic!()
        };
        assert!(sorted.keys.shift > 0);
        assert!(sorted.keys.bytes <= CHUNK);
        assert_eq!(sorted.pass.file.metadata()?.nlink(), 0);
        assert_eq!(index.len(), 406);
        let mut rows = index.rows();
        for (i, (name, mark)) in names[..5]
            .iter()
            .map(|&n| (n.to_owned(), dir))
            .chain((0..400).map(|i| (path(i), file(i))))
            .chain([("é".to_owned(), dir)])
            .enumerate()
        {
            assert_eq!(index.find(&name)?, Some((i, mark)));
            assert_eq!(rows.next().unwrap()?, (name, mark));
        }
        assert!(rows.next().is_none());
        for missing in ["a/b", "a!/é", "z", "📚", &path(400)] {
            assert_eq!(index.find(missing)?, None);
        }
        // Change only the identity of the first file in the second block.
        // Totals, paths, sizes and the remaining 405 rows all match.
        let other = disk::stamp(&tempfile::tempfile_in(profile.path())?).unwrap();
        let mut recheck = Builder::default();
        for row in index.rows() {
            let (name, mut mark) = row?;
            if name == path(1) {
                mark = Mark::File(Stamp {
                    identity: other,
                    size: 1,
                });
            }
            recheck.push(&scratch, name, mark)?;
        }
        assert_eq!(
            recheck
                .verify(&scratch, &index, || false)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        // Swap whole, individually valid blocks from this same pass.
        // A lookup routed by the original sparse keys must report damage,
        // never "not found" or a stamp from the wrong block.
        let file = &sorted.pass.file;
        let mut first = vec![0; BLOCK];
        let mut second = vec![0; BLOCK];
        file.read_exact_at(&mut first, 0)?;
        file.read_exact_at(&mut second, BLOCK as u64)?;
        file.write_all_at(&second, 0)?;
        file.write_all_at(&first, BLOCK as u64)?;
        assert_eq!(
            index.find(&path(1)).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        Ok(())
    }

    #[test]
    fn cancelled_duplicate_or_corrupt_runs_never_finish_a_scan() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let scratch = ReviewIndexes::new(tmp.path());
        let mark = Mark::Directory(disk::stamp(&File::open(tmp.path())?).unwrap());
        let build = || -> io::Result<Builder> {
            let mut builder = Builder::default();
            for name in ["b", "c", "a"] {
                builder.push(&scratch, name.into(), mark)?;
                builder.flush(&scratch)?;
            }
            Ok(builder)
        };
        assert_eq!(
            build()?.finish(&scratch, || true).unwrap_err().kind(),
            ErrorKind::Interrupted
        );
        let mut dup = build()?;
        dup.push(&scratch, "b".into(), mark)?;
        assert_eq!(
            dup.finish(&scratch, || false).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let damaged = build()?;
        let file = &damaged.pass.as_ref().unwrap().file;
        let mut block = vec![0; BLOCK];
        file.read_exact_at(&mut block, 0)?;
        file.write_all_at(&block, BLOCK as u64)?;
        assert_eq!(
            damaged.finish(&scratch, || false).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let index = build()?.finish(&scratch, || false)?;
        let Index::Disk(sorted) = &index else {
            panic!()
        };
        let file = &sorted.pass.file;
        // Even a valid block at the same offset from a different pass
        // must not substitute a different set of verified paths.
        file.write_all_at(&block, 0)?;
        assert_eq!(index.find("b").unwrap_err().kind(), ErrorKind::InvalidData);
        let mut rows = index.rows();
        assert_eq!(
            rows.next().unwrap().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert!(rows.next().is_none());
        file.set_len(BLOCK as u64 - 1)?;
        assert_eq!(
            index.find("a").unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        Ok(())
    }
}
