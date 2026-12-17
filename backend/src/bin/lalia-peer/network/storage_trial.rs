//! Disposable, read-only benchmark. Only the single-source synthetic
//! journal is supported: optional legacy control and initial block setup, then
//! disjoint ordered pages.
//! The signed sidecar caches admission, not permission to sign or serve.
use super::*;
use crate::network::{Journal, ProfileLock};
use lalia::network_view::{Snapshot, View};
use lalia_core::signed::{
    self,
    Value::{self as Field, Array, Bytes, Map, Unsigned},
};
use std::{
    ffi::OsString,
    fs::File,
    io::{BufRead, Read, Seek, SeekFrom, Write},
};

#[path = "storage_search.rs"]
mod search;

const SOURCE: ChannelId = ChannelId {
    guild: 987654321,
    channel: 123,
};
const INDEX: &str = "network.trial";
const KIND: &str = "syntheticDiscordCut";
const BAD: &str = "unsupported or damaged synthetic history";
const CONTROL: usize = 72;
const MAX_BLOCK: usize = 65536;

fn require(ok: bool) -> Result<()> {
    if !ok {
        return Err(BAD.into());
    }
    Ok(())
}

// Both levels use inclusive snowflake bounds. The leaf points to the
// original complete LLJR frame, never a plaintext side copy.
#[derive(Clone)]
struct Block {
    low: u64,
    high: u64,
    offset: u64,
    length: usize,
    digest: Id,
}

impl Block {
    fn field(&self) -> Field {
        Array(vec![
            Unsigned(self.low),
            Unsigned(self.high),
            Unsigned(self.offset),
            Unsigned(self.length as u64),
            Bytes(self.digest.to_vec()),
        ])
    }

    fn parse(value: &Field) -> Result<Self> {
        let Array(fields) = value else {
            return Err(BAD.into());
        };
        let [
            Unsigned(low),
            Unsigned(high),
            Unsigned(offset),
            Unsigned(length),
            Bytes(digest),
        ] = &fields[..]
        else {
            return Err(BAD.into());
        };
        let length = usize::try_from(*length)?;
        require(low <= high && (1..=MAX_BLOCK).contains(&length))?;
        Ok(Self {
            low: *low,
            high: *high,
            offset: *offset,
            length,
            digest: digest.as_slice().try_into()?,
        })
    }

    fn read(&self, file: &mut File) -> Result<Vec<u8>> {
        let mut bytes = vec![0; self.length];
        file.seek(SeekFrom::Start(self.offset))?;
        file.read_exact(&mut bytes)?;
        require(blake3::hash(&bytes).as_bytes() == &self.digest)?;
        Ok(bytes)
    }
}

#[derive(Clone)]
struct Leaf {
    frame: Block,
    // Offset and length within the verified, decrypted General wire.
    start: usize,
    length: usize,
}

impl Leaf {
    fn field(&self) -> Field {
        Array(vec![
            self.frame.field(),
            Unsigned(self.start as u64),
            Unsigned(self.length as u64),
        ])
    }

    fn parse(value: &Field) -> Result<Self> {
        let Array(fields) = value else {
            return Err(BAD.into());
        };
        let [frame, Unsigned(start), Unsigned(length)] = &fields[..] else {
            return Err(BAD.into());
        };
        Ok(Self {
            frame: Block::parse(frame)?,
            start: usize::try_from(*start)?,
            length: usize::try_from(*length)?,
        })
    }
}

struct Trial<'a> {
    journal: File,
    bootstrap: Vec<Vec<u8>>,
    archive: Key,
    roster: &'a Roster,
    scope: Id,
    cipher: Key,
    signer: SigningKey,
}

fn bounds(mirror: &Mirror) -> Result<(u64, u64)> {
    let rows = mirror.page(None, WINDOW);
    require(
        mirror.channels().eq([SOURCE])
            && mirror.channel_title(SOURCE).is_none()
            && rows.len() == mirror.channel_count(SOURCE)
            && !rows.is_empty(),
    )?;
    Ok((cursor(&rows[0]).0, cursor(rows.last().unwrap()).0))
}

impl<'a> Trial<'a> {
    fn prepare(&mut self, dir: &Path, history: &History, directory: &Directory) -> Result<()> {
        let audit = import::Import::walk(directory, history, &self.archive, |_, _, _, _| Ok(()))?;
        let records = history
            .extensions
            .strip_prefix(self.bootstrap.as_slice())
            .ok_or(BAD)?;
        require(audit.positions().count() == records.len() && records.len() > 1)?;
        let mut leaves = Vec::new();
        let mut count = 0;
        let mut last = 0;
        let mut offset = self.journal.stream_position()?;
        for ((ordinal, id), record) in audit.positions().zip(records) {
            let payload = audit.load(ordinal, id)?;
            let saved = super::super::stored(record)?;
            require(id == saved.id && !payload.is_empty())?;
            let inner = saved.open(directory.genesis(), &self.archive)?.1;
            let start = inner
                .windows(payload.len())
                .position(|w| w == payload.as_slice())
                .ok_or(BAD)?;
            let mut view = Mirror::default();
            view.insert_packed(self.roster, &payload)?;
            let (low, high) = bounds(&view)?;
            // No overlap, out-of-order observations or off-page changes.
            require(low > last)?;
            last = high;
            let length = record.len() + lalia::network_log::FRAME_OVERHEAD;
            require(length <= MAX_BLOCK)?;
            let mut raw = vec![0; length];
            self.journal.read_exact(&mut raw)?;
            require(&raw[8..length - 32] == record)?;
            let digest = *blake3::hash(&raw).as_bytes();
            leaves.push((
                Leaf {
                    frame: Block {
                        low,
                        high,
                        offset,
                        length,
                        digest,
                    },
                    start,
                    length: payload.len(),
                },
                view.channel_count(SOURCE),
            ));
            offset += length as u64;
            count += view.channel_count(SOURCE);
        }
        require(offset == self.journal.metadata()?.len())?;
        // Seal prefix metadata separately from the one-page replay suffix.
        let (tail, rows) = leaves.pop().ok_or(BAD)?;
        let path = dir.join(INDEX);
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let mut groups = Vec::new();
        for group in leaves.chunks(128) {
            let nodes = Array(group.iter().map(|(leaf, _)| leaf.field()).collect());
            let encoded = signed::encode(&nodes).map_err(invalid)?;
            let sealed = self.cipher.seal_direct(self.scope, &encoded)?;
            let block = Block {
                low: group[0].0.frame.low,
                high: group.last().unwrap().0.frame.high,
                offset: file.stream_position()?,
                length: sealed.len(),
                digest: *blake3::hash(&sealed).as_bytes(),
            };
            groups.push(block.field());
            file.write_all(&sealed)?;
        }
        let fields = [
            Bytes(self.scope.to_vec()),
            Unsigned((count - rows) as u64),
            Array(groups),
            tail.field(),
            Array(vec![]),
            Map(vec![]),
        ];
        let root = signed::sign(KIND, &fields, &[&self.signer]).map_err(invalid)?;
        let sealed = self.cipher.seal_direct(self.scope, &root)?;
        require(sealed.len() <= MAX_BLOCK)?;
        file.write_all(&sealed)?;
        file.write_all(&u32::try_from(sealed.len())?.to_be_bytes())?;
        file.as_file().sync_all()?;
        crate::publish(&path, file)?;
        println!(
            "{}",
            json!({"index_bytes":fs::metadata(path)?.len(),
                               "tail_bytes":tail.frame.length, "tail_rows":rows})
        );
        Ok(())
    }

    fn page(&mut self, leaf: &Leaf, view: &mut Mirror) -> Result<usize> {
        let raw = leaf.frame.read(&mut self.journal)?;
        let record = raw.get(8..raw.len().saturating_sub(32)).ok_or(BAD)?;
        let saved = super::super::stored(record)?;
        let inner = saved.open(self.roster.pin().genesis, &self.archive)?.1;
        let payload = inner
            .get(leaf.start..)
            .and_then(|s| s.get(..leaf.length))
            .ok_or(BAD)?;
        Ok(view.insert_packed(self.roster, payload)?)
    }

    fn open(mut self, mut file: File) -> Result<Reader<'a>> {
        file.seek(SeekFrom::End(-4))?;
        let mut size = [0; 4];
        file.read_exact(&mut size)?;
        let length = u32::from_be_bytes(size);
        require(length as usize <= MAX_BLOCK)?;
        file.seek(SeekFrom::End(-4 - i64::from(length)))?;
        let mut raw = vec![0; length as usize];
        file.read_exact(&mut raw)?;
        let root = self.cipher.open_direct(self.scope, &raw)?;
        let pinned = self.signer.verifying_key().to_bytes();
        let record = signed::verify(&root, &[pinned], &[]).map_err(invalid)?;
        let Some([Bytes(scope), Unsigned(prefix), Array(groups), tail, _, _]) = record.fields()
        else {
            return Err(BAD.into());
        };
        require(record.kind() == KIND && scope == &self.scope)?;
        let groups = groups
            .iter()
            .map(Block::parse)
            .collect::<Result<Vec<_>>>()?;
        let tail = Leaf::parse(tail)?;
        let mut view = Mirror::default();
        self.page(&tail, &mut view)?;
        require(
            bounds(&view)? == (tail.frame.low, tail.frame.high)
                && groups.last().is_some_and(|b| b.high < tail.frame.low),
        )?;
        let count = usize::try_from(*prefix)?
            .checked_add(view.channel_count(SOURCE))
            .ok_or(BAD)?;
        Ok(Reader {
            trial: self,
            file,
            groups,
            tail,
            count,
        })
    }
}

struct Reader<'a> {
    trial: Trial<'a>,
    file: File,
    groups: Vec<Block>,
    tail: Leaf,
    count: usize,
}

impl Reader<'_> {
    fn group(&mut self, index: usize) -> Result<Vec<Leaf>> {
        let bytes = self.groups[index].read(&mut self.file)?;
        let opened = self.trial.cipher.open_direct(self.trial.scope, &bytes)?;
        let Array(nodes) = signed::decode(&opened).map_err(invalid)? else {
            return Err(BAD.into());
        };
        nodes.iter().map(Leaf::parse).collect()
    }

    // Include one extra row on either side so the production paginator
    // calculates the same continuation tokens as a complete Mirror.
    fn window(&mut self, position: &mut Pagination) -> Result<Vec<Value>> {
        let (bound, forward) = match position.window {
            Window::Latest => (u64::MAX, false),
            Window::Before(c) => (c.0, false),
            Window::After(c) => (c.0, true),
        };
        let mut view = Mirror::default();
        let mut needed = None;
        let mut index = self.groups.partition_point(|group| group.high < bound);
        loop {
            let mut leaves = if index == self.groups.len() {
                vec![self.tail.clone()]
            } else {
                self.group(index)?
            };
            if !forward {
                leaves.reverse();
            }
            for leaf in leaves {
                if forward && leaf.frame.high < bound || !forward && leaf.frame.low > bound {
                    continue;
                }
                self.trial.page(&leaf, &mut view)?;
                let count = view.channel_count(SOURCE);
                let target = needed.get_or_insert_with(|| {
                    let eligible = if forward {
                        view.channel_after(SOURCE, bound, WINDOW)
                    } else {
                        view.channel_page(SOURCE, Some(bound), WINDOW)
                    };
                    count - eligible.len() + WINDOW + 1
                });
                if count >= *target {
                    return Ok(position.rows(&view, Some(SOURCE)));
                }
            }
            if forward && index == self.groups.len() {
                position.window = Window::Latest;
                return self.window(position);
            }
            if !forward && index == 0 {
                break;
            }
            if forward { index += 1 } else { index -= 1 }
        }
        Ok(position.rows(&view, Some(SOURCE)))
    }

    fn serve(&mut self, directory: &Directory, local: EndpointId) -> Result<()> {
        let mut view = View::default();
        let mut position = Pagination::default();
        let mut loaded = false;
        let chat = chat_id(SOURCE);
        for line in io::stdin().lock().lines() {
            let command: Value = serde_json::from_str(&line?)?;
            match command["op"].as_str() {
                Some("snapshot") => {
                    if let Some(channels) = command.get("discord_channels") {
                        require(channels == &json!([]) || channels == &json!([chat]))?;
                        loaded = channels == &json!([chat]);
                    }
                }
                Some("discord-history") if loaded && command["chat"] == chat => {
                    position.advance(&command)?;
                }
                _ => return Err("unsupported synthetic trial command".into()),
            }
            let empty = BTreeSet::new();
            let mut snapshot = view.snapshot(Snapshot {
                genesis: directory.genesis(),
                local,
                routes: &BTreeMap::new(),
                rows: vec![],
                general: Some((vec![], &empty)),
                native: None,
                authors: &directory.authors(),
                sent: &empty,
                seq: command["seq"].as_u64(),
                error: None,
            });
            snapshot["network_read_only"] = "Synthetic read-only trial".into();
            snapshot["chats"].as_array_mut().unwrap().push(json!({
                "id":chat, "name":"#discord-123", "kind":"channel", "encrypted":true,
            }));
            if loaded {
                let rows = self.window(&mut position)?;
                snapshot["rows"] =
                    Value::Array(rows.into_iter().map(|r| decorate_row(r, &chat)).collect());
            }
            snapshot["discord_channels"] = json!({&chat:{
                "count":self.count, "loaded":loaded,
                "older":position.older.filter(|_| loaded).map(token),
                "newer":position.newer.filter(|_| loaded).map(token),
            }});
            println!("{snapshot}");
        }
        Ok(())
    }
}

pub(in crate::network) fn run(
    dir: &Path,
    local: EndpointId,
    directory: Directory,
    lock: ProfileLock,
    key: SigningKey,
    mode: OsString,
) -> Result<()> {
    require(
        std::env::var_os("LALIA_STORAGE_COPY").as_deref() == Some(dir.as_os_str())
            && directory.database_id.is_none()
            && directory.active(local)
            && !directory.roster.requires_update(),
    )?;
    let mut journal = File::open(dir.join("network.journal"))?;
    let mut head = [0; 73];
    let mut file = File::open(dir.join("network.head"))?;
    file.read_exact(&mut head)?;
    require(
        file.metadata()?.len() == 73
            && head[40] == b'A'
            && journal.metadata()?.len() == u64::from_le_bytes(head[..8].try_into()?),
    )?;
    let mut digest = blake3::Hasher::new_derive_key("lalia synthetic storage scope");
    digest
        .update(local.as_bytes())
        .update(&directory.genesis())
        .update(&directory.roster.tip())
        .update(&head);
    // Older measurements had a single grant after genesis. Fresh fixtures
    // have only the founder; don't set up another peer just for framing.
    if let [_, grant] = directory.roster.controls() {
        let mut control = [0; CONTROL];
        journal.read_exact(&mut control)?;
        require(&control[..8] == b"LLJR\0\0\0\0" && &control[8..40] == grant)?;
        digest.update(&control);
    } else {
        require(directory.roster.controls().len() == 1)?;
    }
    // Older fixtures have no private prefix. Bind every framing byte of
    // current signup records to the trial root, including their checksums.
    let mut bootstrap = Vec::new();
    if dir.join("network.direct-head").try_exists()? {
        for _ in 0..2 {
            let mut header = [0; 8];
            journal.read_exact(&mut header)?;
            let length = usize::try_from(u32::from_le_bytes(header[4..].try_into()?))?;
            require(&header[..4] == b"LLJR" && (1..=MAX_BLOCK).contains(&length))?;
            let mut record = vec![0; length + 32];
            journal.read_exact(&mut record).map_err(|_| BAD)?;
            digest.update(&header).update(&record);
            record.truncate(length);
            bootstrap.push(record);
        }
    }
    crate::network::direct::trial_bootstrap(dir, directory.genesis(), &key, &bootstrap)
        .map_err(|_| BAD)?;
    let mut trial = Trial {
        journal,
        bootstrap,
        archive: Key::load(dir)?,
        roster: &directory.roster,
        scope: *digest.finalize().as_bytes(),
        cipher: Key::storage_trial(&key),
        signer: SigningKey::from_bytes(&blake3::derive_key(
            "lalia synthetic cut signer",
            key.as_bytes(),
        )),
    };
    if mode == "prepare" || mode == "scan-replay" {
        let log = lock.open(*local.as_bytes(), directory.roster.controls())?;
        let history = History::inspect(
            &directory,
            Journal::live(crate::network::Store::legacy(log)),
            local,
        )?;
        if mode == "prepare" {
            trial.prepare(dir, &history, &directory)
        } else {
            search::replay(dir, &directory, &history)
        }
    } else {
        let mut reader = trial.open(File::open(dir.join(INDEX))?)?;
        if mode == "scan" {
            search::lazy(&mut reader)
        } else {
            require(mode == "browse")?;
            reader.serve(&directory, local)
        }
    }
}
