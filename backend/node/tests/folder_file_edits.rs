//! A probe of the systems and of the design, not a test of the product: what
//! does each system let a person do with a file while it is given to others
//! (`doc/design/folders.md` 3)? The giver here, `Shared` with its `Disk`, is
//! the test's own. It opens the file only while it reads one block, and no
//! byte may go out that is not the shared file's.
//!
//! The product cannot give such files yet. Its reader takes the place of
//! `Shared` and `Disk` once it exists. Until then this covers nothing of
//! shared folders.
use bao_tree::io::fsm::encode_ranges_validated;
use bao_tree::io::outboard::PreOrderOutboard;
use bao_tree::io::sync::CreateOutboard;
use bao_tree::{BlockSize, ChunkRanges};
use bytes::Bytes;
use iroh::endpoint::{Connection, SendStream, presets};
use iroh::{Endpoint, RelayMode};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Far more than a connection takes in while nobody reads from it.
const SIZE: usize = 24_000_000;
const BLOCK: u64 = 1 << 20;
/// The receiver has read so much when it stops.
const FIRST: usize = 2_000_000;
type Mark = (u64, SystemTime);
type Edit = fn(&Path) -> io::Result<()>;

fn mark(file: &File) -> io::Result<Mark> {
    let meta = file.metadata()?;
    Ok((meta.len(), meta.modified()?))
}

fn bytes(size: usize) -> Vec<u8> {
    let mut x = 1_u32;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x.to_le_bytes()[0]
    };
    (0..size).map(|_| next()).collect()
}

struct Shared {
    path: PathBuf,
    mark: Mark,
    tree: PreOrderOutboard<Bytes>,
    /// Done once while a block is read, with the file open.
    edit: Mutex<Option<Edit>>,
    /// What came of it.
    edited: Mutex<Option<io::Result<()>>>,
}

impl Shared {
    fn block(&self, start: u64) -> io::Result<Bytes> {
        let mut file = File::open(&self.path)?;
        if mark(&file)? != self.mark {
            return Err(io::Error::other("changed"));
        }
        if start >= 3 * BLOCK
            && let Some(edit) = self.edit.lock().unwrap().take()
        {
            *self.edited.lock().unwrap() = Some(edit(&self.path));
        }
        file.seek(SeekFrom::Start(start))?;
        let mut block = Vec::new();
        file.take(BLOCK).read_to_end(&mut block)?;
        Ok(block.into())
    }

    fn tree(&self) -> PreOrderOutboard<Bytes> {
        PreOrderOutboard {
            root: self.tree.root,
            tree: self.tree.tree,
            data: self.tree.data.clone(),
        }
    }
}

struct Disk {
    shared: Arc<Shared>,
    block: Option<(u64, Bytes)>,
}

impl iroh_io::AsyncSliceReader for Disk {
    async fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Bytes> {
        let start = offset / BLOCK * BLOCK;
        let block = match &self.block {
            Some((at, block)) if *at == start => block.clone(),
            _ => {
                let shared = self.shared.clone();
                let read = tokio::task::spawn_blocking(move || shared.block(start));
                let block = read.await??;
                self.block = Some((start, block.clone()));
                block
            }
        };
        let from = usize::try_from(offset - start).unwrap().min(block.len());
        Ok(block.slice(from..(from + len).min(block.len())))
    }

    async fn size(&mut self) -> io::Result<u64> {
        unreachable!("the tree knows the size")
    }
}

struct Wire(SendStream);

impl iroh_io::AsyncStreamWriter for Wire {
    async fn write(&mut self, data: &[u8]) -> io::Result<()> {
        Ok(self.0.write_all(data).await?)
    }
    async fn write_bytes(&mut self, data: Bytes) -> io::Result<()> {
        Ok(self.0.write_chunk(data).await?)
    }
    async fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn give(shared: Arc<Shared>, send: SendStream) {
    let disk = Disk {
        shared: shared.clone(),
        block: None,
    };
    let mut wire = Wire(send);
    let all = ChunkRanges::all();
    match encode_ranges_validated(disk, shared.tree(), &all, &mut wire).await {
        Ok(()) => wire.0.finish().unwrap(),
        Err(_) => wire.0.reset(1_u8.into()).unwrap(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum When {
    /// The answer is stuck, because the receiver takes nothing more.
    Stuck,
    /// The file is open.
    Reading,
}

struct Trial {
    dir: tempfile::TempDir,
    shared: Arc<Shared>,
    truth: Vec<u8>,
    conn: Connection,
    _ends: [Endpoint; 2],
}

impl Trial {
    async fn new(data: &[u8]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("film.mkv");
        fs::write(&path, data).unwrap();
        let file = File::open(&path).unwrap();
        let mark = mark(&file).unwrap();
        let block = BlockSize::from_chunk_log(4);
        let tree: PreOrderOutboard<Vec<u8>> =
            PreOrderOutboard::create_sized(file, data.len() as u64, block).unwrap();
        assert_eq!(tree.root, blake3::hash(data));
        let shared = Arc::new(Shared {
            path,
            mark,
            tree: PreOrderOutboard {
                root: tree.root,
                tree: tree.tree,
                data: tree.data.into(),
            },
            edit: Mutex::default(),
            edited: Mutex::default(),
        });
        let mut truth = Vec::new();
        let all = ChunkRanges::all();
        let honest = Bytes::copy_from_slice(data);
        let right = encode_ranges_validated(honest, shared.tree(), &all, &mut truth);
        right.await.unwrap();

        let bind = || Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled);
        let from = bind().alpns(vec![b"film".to_vec()]).bind().await.unwrap();
        let to = bind().bind().await.unwrap();
        let (server, giver) = (from.clone(), shared.clone());
        tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            while let Ok((send, _)) = conn.accept_bi().await {
                tokio::spawn(give(giver.clone(), send));
            }
        });
        let conn = to.connect(from.addr(), b"film").await.unwrap();
        Self {
            dir,
            shared,
            truth,
            conn,
            _ends: [from, to],
        }
    }

    /// If all of it arrives. Whatever arrives must be right.
    async fn load(&self, edit: Option<(When, Edit)>) -> bool {
        if let Some((When::Reading, edit)) = edit {
            *self.shared.edit.lock().unwrap() = Some(edit);
        }
        let (mut ask, mut answer) = self.conn.open_bi().await.unwrap();
        ask.write_all(b"?").await.unwrap();
        let mut got = vec![0; FIRST];
        answer.read_exact(&mut got).await.unwrap();
        if let Some((When::Stuck, edit)) = edit {
            *self.shared.edited.lock().unwrap() = Some(edit(&self.shared.path));
        }
        let whole = loop {
            match answer.read_chunk(1 << 16).await {
                Ok(Some(chunk)) => got.extend_from_slice(&chunk),
                Ok(None) => break true,
                Err(_) => break false,
            }
        };
        assert!(self.truth.starts_with(&got), "a wrong byte went out");
        assert_eq!(whole, got.len() == self.truth.len());
        whole
    }
}

/// The worst case: neither the size nor the time tells of it.
fn change_unseen(path: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let time = file.metadata()?.modified()?;
    let at = SeekFrom::Start(SIZE as u64 - 1_000_000);
    file.seek(at)?;
    let mut byte = [0];
    file.read_exact(&mut byte)?;
    file.seek(at)?;
    file.write_all(&[!byte[0]])?;
    file.set_modified(time)
}

fn save_anew(path: &Path) -> io::Result<()> {
    fs::write(path, vec![7; SIZE])?;
    let later = SystemTime::now() + std::time::Duration::from_secs(60);
    OpenOptions::new()
        .write(true)
        .open(path)?
        .set_modified(later)
}

fn cut(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .open(path)?
        .set_len(SIZE as u64 / 2)
}

fn lengthen(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(b"more")
}

fn rename(path: &Path) -> io::Result<()> {
    fs::rename(path, path.with_extension("old"))
}

fn replace(path: &Path) -> io::Result<()> {
    let new = path.with_extension("new");
    fs::write(&new, vec![7; SIZE])?;
    fs::rename(new, path)
}

fn delete(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_person_can_do_everything_and_no_wrong_byte_goes_out() {
    let data = bytes(SIZE);
    let edits: [(&str, Edit); 7] = [
        ("changed unseen", change_unseen),
        ("saved anew", save_anew),
        ("cut", cut),
        ("longer", lengthen),
        ("renamed", rename),
        ("replaced", replace),
        ("deleted", delete),
    ];
    // Every case is tried, so that one run on another system tells all.
    let mut refused = Vec::new();
    for (name, edit) in edits {
        for when in [When::Stuck, When::Reading] {
            let trial = Trial::new(&data).await;
            let whole = trial.load(Some((when, edit))).await;
            let edited = trial.shared.edited.lock().unwrap().take();
            println!("{name}, {when:?}: {edited:?}");
            if let Err(error) = edited.expect("no edit") {
                refused.push(format!("{name}, {when:?}: {error}"));
                continue;
            }
            assert!(!whole, "all of it arrived");
            if name == "renamed" {
                let old = trial.dir.path().join("film.old");
                fs::rename(old, &trial.shared.path).unwrap();
                assert!(trial.load(None).await, "it is back");
            }
        }
    }
    let untouched = Trial::new(&data).await;
    assert!(untouched.load(None).await);
    assert!(refused.is_empty(), "the person cannot: {refused:#?}");
}
