//! SQLite's checkpoint covers the entire input. Legacy public-log repair
//! requires a separate sealed tip to detect incomplete private history.
use super::*;
pub(super) use seal::direct::HEAD;
use seal::direct::next;
use std::{io::Read, path::PathBuf};
use zeroize::Zeroizing;

const PARTIAL: &str = "network.direct-head.partial";
const IMPORT: &[u8] = b"block-import\0";
const FIRST: &[u8] = b"first-frame\0";
const STAGING: usize = 128 * 1024 * 1024;

pub(super) enum Selection {
    Empty,
    Exact,
    Settle,
}

pub(super) struct Chain {
    dir: PathBuf,
    genesis: Id,
    frames: seal::Key,
    anchor: Option<seal::Key>,
    pub(super) tip: Id,
    previous: Option<Id>,
    importing: Option<Id>,
    completed: Option<(Id, Id)>,
    anchored: bool,
}

impl Chain {
    pub(super) fn new(dir: &Path, genesis: Id, key: &SigningKey) -> Self {
        Self {
            dir: dir.to_owned(),
            genesis,
            frames: seal::Key::direct(key),
            anchor: Some(seal::Key::direct_head(key)),
            tip: [0; 32],
            previous: None,
            importing: None,
            completed: None,
            anchored: false,
        }
    }

    pub(super) fn for_history(
        dir: &Path,
        genesis: Id,
        key: &SigningKey,
        history: &History,
    ) -> Self {
        let chain = Self::new(dir, genesis, key);
        match history.log {
            #[cfg(target_os = "linux")]
            Journal::Open(Store::Sqlite(_), _) => Self {
                anchor: None,
                ..chain
            },
            _ => chain,
        }
    }

    fn extend(&mut self, ciphertext: &[u8]) {
        self.previous = Some(self.tip);
        self.tip = next(self.tip, ciphertext);
        self.completed = None;
    }

    // Track authenticated delimiters even during read-only inspection
    // beyond an unsupported operation. The witness binds the exact
    // ciphertext prefix and final view ID. Only Replay::finish compares
    // that ID to the signed begin record and admits its graph.
    pub(super) fn delimit(&mut self, record: &Value) {
        if record.get("block_import").is_some() {
            self.importing = self.previous;
        } else if let Some(end) = record.get("block_import_end") {
            self.completed = self.importing.take().zip(Id::deserialize(end).ok());
        }
    }

    pub(super) fn open(&mut self, ciphertext: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let data = self
            .frames
            .open_local_frame(self.genesis, self.tip, ciphertext)?;
        self.extend(ciphertext);
        Ok(data)
    }

    /// Match the authenticated selection without cleaning up or repairing
    /// anything. The journal may have committed just before a head rename.
    pub(super) fn inspect(&self) -> io::Result<Selection> {
        let Some(anchor) = &self.anchor else {
            for name in [HEAD, PARTIAL] {
                match self.dir.join(name).symlink_metadata() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                    Ok(_) => return Err(invalid("competing private head")),
                }
            }
            return Ok(if self.tip == [0; 32] {
                Selection::Empty
            } else {
                Selection::Exact
            });
        };
        let path = self.dir.join(HEAD);
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.tip == [0; 32] => {
                return Ok(Selection::Empty);
            }
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_file() => return Err(invalid("invalid private head")),
            _ => {}
        }
        let mut sealed = Vec::new();
        // The largest witness has two tips and one view ID.
        fs::File::open(path)?
            .take(u64::try_from(IMPORT.len() + 3 * 32 + 12 + 16 + 1).map_err(invalid)?)
            .read_to_end(&mut sealed)?;
        let clear = anchor.open_direct(self.genesis, &sealed)?;
        if clear.len() != 32
            && let Some(data) = clear.strip_prefix(FIRST)
        {
            let first: Id = data.try_into().map_err(invalid)?;
            if first == [0; 32] {
                return Err(invalid("invalid initial private tip"));
            }
            return match self.previous {
                None => Ok(Selection::Empty),
                Some(previous) if previous == [0; 32] && self.tip == first => Ok(Selection::Settle),
                _ => Err(invalid("inconsistent initial private tip")),
            };
        }
        if clear.len() != 32
            && let Some(data) = clear.strip_prefix(IMPORT)
        {
            let ([before, after, view], []) = data.as_chunks::<32>() else {
                return Err(invalid("invalid private import witness"));
            };
            if before == after
                || (self.tip != *before
                    && !(self.tip == *after && self.completed == Some((*before, *view))))
            {
                return Err(invalid("inconsistent private import witness"));
            }
            return Ok(Selection::Settle);
        }
        let saved: Id = clear.as_slice().try_into().map_err(invalid)?;
        if saved == self.tip {
            Ok(Selection::Exact)
        } else if Some(saved) == self.previous && self.completed.is_none() {
            Ok(Selection::Settle)
        } else {
            Err(invalid("inconsistent private head"))
        }
    }

    pub(super) fn reconcile(&mut self, writable: bool) -> io::Result<()> {
        let selection = self.inspect()?;
        if writable && self.anchor.is_some() {
            match fs::remove_file(self.dir.join(PARTIAL)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        match selection {
            Selection::Empty => return Ok(()),
            Selection::Exact => {}
            Selection::Settle if writable => self.publish(&self.tip)?,
            Selection::Settle => return Err(invalid("unsettled private head")),
        }
        self.anchored = true;
        Ok(())
    }

    // A sealed empty head (including a replacement journal) is not a
    // never-initialized installation.
    pub(super) fn uninitialized(&self) -> bool {
        !self.anchored && self.previous.is_none()
    }

    fn publish(&self, data: &[u8]) -> io::Result<()> {
        let Some(anchor) = &self.anchor else {
            return Ok(());
        };
        let sealed = anchor.seal_direct(self.genesis, data)?;
        let mut file = tempfile::Builder::new()
            .prefix(PARTIAL)
            .rand_bytes(0)
            .tempfile_in(&self.dir)?;
        file.write_all(&sealed)?;
        file.as_file().sync_all()?;
        file.persist(self.dir.join(HEAD))?;
        #[cfg(unix)]
        fs::File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    pub(super) fn append(&mut self, history: &mut History, data: &[u8]) -> io::Result<()> {
        let ciphertext = self.frames.seal_local_frame(self.genesis, self.tip, data)?;
        if !self.anchored && self.anchor.is_some() {
            // A crash here must not make an original installation look
            // like a replacement with a deliberate zero-tip anchor.
            let first = next(self.tip, &ciphertext);
            self.publish(&Zeroizing::new([FIRST, &first].concat()))?;
        }
        history.append_extension([&[PRIVATE], ciphertext.as_slice()].concat())?;
        self.extend(&ciphertext);
        self.anchored = true;
        self.publish(&self.tip)
    }

    pub(super) fn batch(&mut self, view: Id) -> Batch<'_> {
        Batch {
            tip: self.tip,
            chain: self,
            view,
            packets: vec![],
            bytes: 0,
        }
    }
}

pub(super) struct Batch<'a> {
    chain: &'a mut Chain,
    view: Id,
    tip: Id,
    packets: Vec<Vec<u8>>,
    bytes: usize,
}

impl Batch<'_> {
    pub(super) fn push(&mut self, data: Zeroizing<Vec<u8>>) -> io::Result<()> {
        let ciphertext = self
            .chain
            .frames
            .seal_local_frame(self.chain.genesis, self.tip, &data)?;
        let size = 1 + ciphertext.len();
        // Include the shared frame and resident vector overhead. No
        // allocation from a claimed statement count or peer framing.
        let charge = size + 128;
        if size > 65_536 || charge > STAGING - self.bytes {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.packets
            .try_reserve(1)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        let mut packet = Vec::new();
        packet
            .try_reserve_exact(size)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        packet.push(PRIVATE);
        packet.extend_from_slice(&ciphertext);
        self.tip = next(self.tip, &ciphertext);
        self.bytes += charge;
        self.packets.push(packet);
        Ok(())
    }

    fn fence(&self) -> io::Result<()> {
        if !self.chain.anchored || self.tip == self.chain.tip {
            return Err(invalid("missing private import boundary"));
        }
        let data = Zeroizing::new([IMPORT, &self.chain.tip, &self.tip, &self.view].concat());
        self.chain.publish(&data)
    }

    pub(super) fn reserve(&self, history: &mut History) -> io::Result<()> {
        history
            .extensions
            .try_reserve(self.packets.len())
            .map_err(|_| io::ErrorKind::OutOfMemory.into())
    }

    pub(super) fn publish(self, history: &mut History) -> io::Result<()> {
        let log = history.log.writer()?;
        self.fence()?;
        log.append_batch(&self.packets)?;
        self.chain.publish(&self.tip)?;
        self.chain.completed = Some((self.chain.tip, self.view));
        self.chain.tip = self.tip;
        self.chain.previous = None;
        history.extensions.extend(self.packets);
        Ok(())
    }
}
