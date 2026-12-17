//! Read-only import. The worker may quarantine or repair a machine-local
//! journal. Neither operation is allowed on a locked migration snapshot.
use super::*;
use std::io;
use zeroize::Zeroize;

pub(crate) struct Snapshot(Journal);

impl Drop for Snapshot {
    fn drop(&mut self) {
        for map in std::iter::once(&mut self.0.extensions).chain(&mut self.0.rows) {
            map.values_mut().for_each(Zeroize::zeroize);
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, UNAVAILABLE)
}

fn encode(map: &Fields) -> io::Result<Zeroizing<Vec<u8>>> {
    postcard::to_stdvec(map)
        .map(Zeroizing::new)
        .map_err(|_| invalid())
}

impl Snapshot {
    pub(crate) fn inspect(key: &seal::Key, genesis: Id, bytes: Option<&[u8]>) -> io::Result<Self> {
        let Some(bytes) = bytes else {
            return Ok(Self(Journal::default()));
        };
        if bytes.len() as u64 > MAX_FILE {
            return Err(invalid());
        }
        match decode(key, genesis, bytes) {
            Ok((journal, _)) => Self::checked(journal),
            Err(Failure::Unsupported) => Err(io::ErrorKind::Unsupported.into()),
            Err(Failure::Damaged | Failure::Torn(_)) => Err(invalid()),
        }
    }

    fn checked(journal: Journal) -> io::Result<Self> {
        let history = Self(journal);
        // The sealed input bounds the decoder, not necessarily the size
        // of row maps after converting a legacy untagged list.
        let mut remaining = MAX_FILE;
        for map in std::iter::once(&history.0.extensions).chain(&history.0.rows) {
            let len = postcard::experimental::serialized_size(map).map_err(|_| invalid())?;
            remaining = remaining.checked_sub(len as u64).ok_or_else(invalid)?;
        }
        Ok(history)
    }

    pub(crate) fn extensions(&self) -> io::Result<Zeroizing<Vec<u8>>> {
        encode(&self.0.extensions)
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = io::Result<(bool, Zeroizing<Vec<u8>>)>> {
        self.0
            .rows
            .iter()
            .map(|row| Ok((visible(row).is_some(), encode(row)?)))
    }

    pub(crate) fn visible_ordinals(&self) -> impl DoubleEndedIterator<Item = usize> {
        self.0
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| visible(row).map(|_| i))
    }
}

#[test]
fn the_map_budget_includes_hidden_rows_and_global_extensions() {
    // One empty global map, one empty row and a hidden row with a
    // four-byte varint length and opaque field. Nothing is recallable.
    let mut journal = Journal::default();
    journal.rows.push(Fields::new());
    journal
        .rows
        .push(Fields::from([("future".into(), vec![0; 1 << 21])]));
    let size = |row| postcard::experimental::serialized_size(row).unwrap();
    let overhead =
        size(&journal.extensions) + size(&journal.rows[0]) + size(&journal.rows[1]) - (1 << 21);
    let limit = usize::try_from(MAX_FILE).unwrap() - overhead;
    journal.rows[1].get_mut("future").unwrap().resize(limit, 0);
    let mut exact = Snapshot::checked(journal).unwrap();
    assert_eq!(exact.visible_ordinals().count(), 0);
    exact.0.rows.push(Fields::new());
    assert!(Snapshot::checked(std::mem::take(&mut exact.0)).is_err());
}
