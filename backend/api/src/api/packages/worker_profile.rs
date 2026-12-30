//! The Windows owner's private intent. Never enumerate it as a package.
use super::records;
use lalia_highlight_desktop::profile::{Folder, Name, Record};
use lalia_node::{decode_cbor, encode_cbor};
use minicbor::{Decode, Decoder, Encode, bytes::ByteArray};
use std::io;
use std::path::Path;

const FILE: &str = "worker-profile";

mod home;
#[cfg(all(windows, feature = "installed-extensions"))]
pub(crate) use home::Home;

impl super::Library {
    fn confirmed_empty(&self) -> bool {
        self.status()
            .is_ok_and(|s| !s.more && !s.unexpected && s.slots.is_empty())
    }
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Stored {
    #[n(0)]
    volume: u64,
    #[n(1)]
    file: ByteArray<16>,
    #[n(2)]
    current: Option<ByteArray<16>>,
    #[n(3)]
    pending: Vec<ByteArray<16>>,
    #[n(4)]
    removing: bool,
}

fn encode(record: &Record) -> io::Result<Vec<u8>> {
    if !record.consistent() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = |n: Name| ByteArray::from(n.to_be_bytes());
    encode_cbor(&Stored {
        volume: record.folder.volume_serial,
        file: record.folder.file_id.into(),
        current: record.current.map(name),
        pending: record.pending.iter().copied().map(name).collect(),
        removing: record.removing,
    })
    .map_err(io::Error::other)
}

// A damaged record grants nothing. A newer record must survive an older
// Lalia, even if its known fields look usable.
fn unknown_field(bytes: &[u8]) -> Option<bool> {
    let mut d = Decoder::new(bytes);
    for _ in 0..d.map().ok()?? {
        if d.u64().ok()? > 4 {
            return Some(true);
        }
        d.skip().ok()?;
    }
    Some(false)
}

fn decode(bytes: &[u8]) -> Option<Record> {
    let value: Stored = decode_cbor(bytes).ok()?;
    let name = |b: ByteArray<16>| Name::from_be_bytes(b.into());
    let record = Record {
        folder: Folder {
            volume_serial: value.volume,
            file_id: value.file.into(),
        },
        current: value.current.map(name),
        pending: value.pending.into_iter().map(name).collect(),
        removing: value.removing,
    };
    (encode(&record).ok()? == bytes).then_some(record)
}

pub(super) fn read(dir: &Path, folder: Folder) -> io::Result<Option<Record>> {
    let raw = match records::read(&dir.join(FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if let Some(bytes) = records::payload(&raw) {
        if unknown_field(&bytes) == Some(true) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if let Some(record) = decode(&bytes) {
            // Preserve the recorded identity. The owner checks it against
            // the open folder before using any of these names.
            return Ok(Some(record));
        }
    }
    Ok(Some(Record {
        folder,
        ..Record::default()
    }))
}

pub(super) fn save(dir: &Path, folder: Folder, record: &Record) -> io::Result<()> {
    if record.folder != folder {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Never replace a newer or unreadable record, including after an
    // uncertain save. The caller holds the profile writer lock.
    read(dir, folder)?;
    records::save(&dir.join(FILE), encode(record)?, || {
        lalia_node::flush(dir).map_err(io::Error::other)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use std::fs;

    #[test]
    fn only_a_complete_empty_library_retires_the_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("extensions");
        let library = super::super::Library::open(&path).unwrap();
        assert!(library.confirmed_empty());
        let slot = path.join("filter-friends.lalia");
        fs::write(&slot, super::super::tests::fixture()).unwrap();
        assert!(!library.confirmed_empty());
        fs::write(&slot, b"damaged").unwrap();
        assert!(!library.confirmed_empty());
        fs::remove_file(&slot).unwrap();
        fs::create_dir(&slot).unwrap();
        assert!(!library.confirmed_empty());
        fs::remove_dir(&slot).unwrap();
        fs::write(path.join("unexpected"), b"").unwrap();
        assert!(!library.confirmed_empty());
        fs::remove_file(path.join("unexpected")).unwrap();
        assert!(library.confirmed_empty());
        fs::rename(&path, tmp.path().join("moved")).unwrap();
        assert!(!library.confirmed_empty());
    }

    #[hegel::test(test_cases = 96)]
    fn round_trip_and_detect_damage(tc: TestCase) {
        let id = || {
            tc.draw(gs::binary().min_size(16).max_size(16))
                .try_into()
                .unwrap()
        };
        let folder = Folder {
            volume_serial: tc.draw(gs::integers()),
            file_id: id(),
        };
        let current = tc.draw(gs::booleans()).then(|| Name::from_be_bytes(id()));
        let mut pending = Vec::new();
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(8)) {
            let name = Name::from_be_bytes(id());
            if Some(name) != current && !pending.contains(&name) {
                pending.push(name);
            }
        }
        let record = Record {
            folder,
            current,
            pending,
            removing: current.is_some() && tc.draw(gs::booleans()),
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join(FILE);
        assert_eq!(read(dir, folder).unwrap(), None);
        save(dir, folder, &record).unwrap();
        let original = fs::read(&path).unwrap();
        let other = Folder {
            volume_serial: folder.volume_serial ^ 1,
            ..folder
        };
        assert_eq!(read(dir, other).unwrap().as_ref(), Some(&record));
        assert!(save(dir, other, &record).is_err());
        let saved = read(dir, folder).unwrap().unwrap();
        assert_eq!(saved, record);
        save(dir, folder, &saved).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);
        let cut = tc.draw(gs::integers::<usize>().max_value(original.len() - 1));
        let mut changed = original.clone();
        changed[cut] ^= 1;
        for damage in [changed.as_slice(), &original[..cut]] {
            fs::write(&path, damage).unwrap();
            let empty = read(dir, folder).unwrap().unwrap();
            assert_eq!(
                empty,
                Record {
                    folder,
                    ..Record::default()
                }
            );
            assert_eq!(fs::read(&path).unwrap(), damage);
        }
    }

    #[test]
    fn reject_inconsistent_noncanonical_and_future_records() {
        let folder = Folder::default();
        let record = Record {
            folder,
            current: Some(Name::MAX),
            pending: (0..8).collect(),
            removing: true,
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join(FILE);
        save(dir, folder, &record).unwrap();
        let refuses = |bad: Record| assert!(save(dir, folder, &bad).is_err());
        for pending in [vec![1, 1], vec![Name::MAX], (0..9).collect()] {
            refuses(Record {
                pending,
                ..record.clone()
            });
        }
        refuses(Record {
            current: None,
            ..record.clone()
        });
        assert_eq!(read(dir, folder).unwrap().unwrap(), record);
        let bytes = encode(&record).unwrap();
        assert_eq!(&bytes[..3], &[0xa5, 0, 0]);
        let mut duplicate = bytes.clone();
        duplicate[0] = 0xa6;
        duplicate.extend([0, 0]);
        let long = [&[0xa5, 0, 0x18, 0][..], &bytes[3..]].concat();
        let trailing = [bytes.as_slice(), &[0]].concat();
        for bad in [duplicate, long, trailing] {
            records::save(&path, bad, || Ok(())).unwrap();
            assert_eq!(read(dir, folder).unwrap(), Some(Record::default()));
        }
        let mut future = bytes;
        future[0] = 0xa6;
        future.extend([5, 0]);
        records::save(&path, future, || Ok(())).unwrap();
        let original = fs::read(&path).unwrap();
        assert_eq!(
            read(dir, folder).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        refuses(record.clone());
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(read(dir, folder).is_err());
        refuses(record);
    }
}
