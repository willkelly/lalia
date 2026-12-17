//! Record framing for General history. Legacy [`Segment`]s frame sealed
//! deposits directly. New blobs frame reconstruction records *inside*
//! the packed segment seal. Only the finished blob is content-addressed.

pub mod packed;

use crate::blob::BlobId;
use std::io;

pub const MAX_DEPOSITS: usize = 64;
pub const MAX_DEPOSIT: usize = 64 * 1024;
pub const MAX_SEGMENT: usize = MAX_DEPOSITS * (4 + MAX_DEPOSIT);

/// A raw Iroh content address and byte range, excluding the length prefix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    pub id: BlobId,
    pub offset: usize,
    pub length: usize,
}

pub struct Segment {
    id: BlobId,
    bytes: Vec<u8>,
    entries: Vec<Entry>,
}

pub fn digest(bytes: &[u8]) -> BlobId {
    BlobId::from_bytes(*blake3::hash(bytes).as_bytes())
}

fn check_length(length: usize) -> io::Result<()> {
    if !(1..=MAX_DEPOSIT).contains(&length) {
        return Err(io::Error::other("invalid archive deposit length"));
    }
    Ok(())
}

/// Frame one range in the supplied sequence order.
pub fn frame(records: &[&[u8]]) -> io::Result<Vec<u8>> {
    if !(1..=MAX_DEPOSITS).contains(&records.len()) {
        return Err(io::Error::other("invalid archive deposit count"));
    }
    let mut size = 0;
    for record in records {
        check_length(record.len())?;
        size += 4 + record.len();
    }
    let mut bytes = Vec::with_capacity(size);
    for record in records {
        let length = u32::try_from(record.len()).map_err(io::Error::other)?;
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(record);
    }
    Ok(bytes)
}

/// Validate all lengths and the number of records before returning any.
pub fn records(mut input: &[u8]) -> io::Result<Vec<&[u8]>> {
    let mut records = Vec::new();
    while !input.is_empty() {
        if records.len() == MAX_DEPOSITS {
            return Err(io::Error::other("too many archive deposits"));
        }
        let (prefix, rest) = input
            .split_first_chunk::<4>()
            .ok_or_else(|| io::Error::other("truncated archive length"))?;
        let length = usize::try_from(u32::from_be_bytes(*prefix)).map_err(io::Error::other)?;
        check_length(length)?;
        let (record, tail) = rest
            .split_at_checked(length)
            .ok_or_else(|| io::Error::other("truncated archive deposit"))?;
        records.push(record);
        input = tail;
    }
    if records.is_empty() {
        return Err(io::Error::other("empty archive segment"));
    }
    Ok(records)
}

impl Segment {
    /// Pack one legacy range in the supplied sequence order.
    #[cfg(test)]
    fn pack(deposits: &[&[u8]]) -> io::Result<Self> {
        let bytes = frame(deposits)?;
        Self::index(digest(&bytes), bytes)
    }

    /// Check the entire blob against its expected address before indexing.
    /// Bound incoming reads to [`MAX_SEGMENT`] bytes.
    pub fn verify(expected: BlobId, bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() > MAX_SEGMENT || digest(&bytes) != expected {
            return Err(io::Error::other("invalid archive segment"));
        }
        Self::index(expected, bytes)
    }

    fn index(id: BlobId, bytes: Vec<u8>) -> io::Result<Self> {
        let mut offset = 0;
        let mut entries = Vec::new();
        for deposit in records(&bytes)? {
            offset += 4;
            entries.push(Entry {
                id: digest(deposit),
                offset,
                length: deposit.len(),
            });
            offset += deposit.len();
        }
        Ok(Self { id, bytes, entries })
    }

    pub fn id(&self) -> BlobId {
        self.id
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Match the requested address and range against the immutable index.
    pub fn deposit(&self, slot: usize, expected: Entry) -> io::Result<&[u8]> {
        if self.entries.get(slot) != Some(&expected) {
            return Err(io::Error::other("archive deposit mismatch"));
        }
        Ok(&self.bytes[expected.offset..expected.offset + expected.length])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh_blobs::Hash;

    #[test]
    fn original_bytes_and_iroh_addresses_survive_indexed_reads() {
        let deposits: &[&[u8]] = &[b"\xff\0", b"a", b"xyz"];
        let segment = Segment::pack(deposits).unwrap();
        let wire = b"\0\0\0\x02\xff\0\0\0\0\x01a\0\0\0\x03xyz";
        assert_eq!(segment.bytes(), wire);
        assert_eq!(segment.id().as_bytes(), Hash::new(wire).as_bytes());
        let opened = Segment::verify(segment.id(), wire.to_vec()).unwrap();
        assert_eq!(opened.entries(), segment.entries());
        for (slot, offset) in [4, 10, 15].into_iter().enumerate().rev() {
            let deposit = deposits[slot];
            let entry = segment.entries()[slot];
            assert_eq!(entry.id.as_bytes(), Hash::new(deposit).as_bytes());
            assert_eq!((entry.offset, entry.length), (offset, deposit.len()));
            assert_eq!(opened.deposit(slot, entry).unwrap(), deposit);
        }
    }

    #[test]
    fn a_complete_frame_is_not_a_complete_two_deposit_segment() {
        let one = Segment::pack(&[b"x"]).unwrap();
        let two = Segment::pack(&[b"x", b"y"]).unwrap();
        let bytes = one.bytes().to_vec();
        assert!(Segment::verify(one.id(), bytes.clone()).is_ok());
        assert!(Segment::verify(two.id(), bytes).is_err());
        assert!(Segment::verify(one.id(), two.bytes().to_vec()).is_err());
    }

    #[test]
    fn reject_substitutions_even_outside_the_requested_range() {
        let segment = Segment::pack(&[b"abc", b"xyz"]).unwrap();
        let mut replaced = segment.bytes().to_vec();
        *replaced.last_mut().unwrap() ^= 1;
        assert!(Segment::verify(segment.id(), replaced).is_err());
        let first = segment.entries()[0];
        let reject = |entry| assert!(segment.deposit(0, entry).is_err());
        let id = segment.entries()[1].id;
        reject(Entry { id, ..first });
        reject(Entry {
            offset: usize::MAX,
            ..first
        });
        reject(Entry { length: 2, ..first });
        assert!(segment.deposit(1, first).is_err());
        assert!(segment.deposit(usize::MAX, first).is_err());
    }

    #[test]
    fn reject_bad_framing_even_with_a_matching_hash() {
        let reject = |bytes: Vec<u8>| assert!(Segment::verify(digest(&bytes), bytes).is_err());
        reject(Vec::new());
        reject(vec![0; 4]);
        reject(vec![255; 4]);
        reject(b"\0\0\0\x01a".repeat(65));
        reject(b"\0\0\0\x01a\0\0\0".to_vec());
        reject(b"\0\0\0\x01a\0\0\0\x02b".to_vec());
        reject([&65_537_u32.to_be_bytes()[..], &vec![0; 65_537]].concat());
        reject(vec![0; MAX_SEGMENT + 1]);
    }

    #[test]
    fn enforce_pack_limits_and_read_the_last_full_size_deposit() {
        assert!(Segment::pack(&[]).is_err());
        assert!(Segment::pack(&[b""]).is_err());
        assert!(Segment::pack(&[b"x".as_slice(); 65]).is_err());
        assert!(Segment::pack(&[&vec![0; 65_537]]).is_err());
        let full = vec![42; 65_536];
        let packed = Segment::pack(&[full.as_slice(); 64]).unwrap();
        assert_eq!(packed.bytes().len(), MAX_SEGMENT);
        let last = packed.entries()[63];
        let opened = Segment::verify(packed.id(), packed.bytes().to_vec()).unwrap();
        assert_eq!(opened.deposit(63, last).unwrap(), full);
    }
}
