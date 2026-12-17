//! An offline General checkpoint. Immutable sealed ranges preserve the
//! original signed deposits. The private index belongs to this profile.
use super::*;
use lalia::{
    blob::BlobId,
    network_archive::{self, MAX_DEPOSITS},
};
use std::io::Read;

const INDEX: &str = "general.index";
const MAX_INDEX: usize = 64 * 1024 * 1024;

fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    crate::publish(path, crate::stage(path, data)?)
}

pub(super) fn read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(u64::try_from(limit).map_err(invalid)?.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("archive file exceeds its limit"));
    }
    Ok(bytes)
}

struct Range {
    signer: Id,
    secret: Zeroizing<Id>,
    records: Vec<Zeroizing<Vec<u8>>>,
    receipts: Vec<u8>,
}

impl Range {
    fn finish(self, genesis: Id, dest: &Path, index: &mut Vec<u8>) -> io::Result<()> {
        let records: Vec<_> = self.records.iter().map(|r| r.as_slice()).collect();
        let blob = Key::seal_segment(genesis, self.signer, &self.secret, &records)?;
        let hash = network_archive::digest(&blob);
        write(&dest.join(hash.to_string()), &blob)?;
        index.extend_from_slice(hash.as_bytes());
        index.extend(self.signer);
        index.extend_from_slice(self.secret.as_slice());
        index.extend(self.receipts);
        if index.len() > MAX_INDEX - 28 {
            return Err(invalid("General archive index too large"));
        }
        Ok(())
    }
}

type Recovered = (Sealed, Zeroizing<Vec<u8>>, Binding);

fn open_segment(
    genesis: Id,
    signer: Id,
    secret: &Id,
    hash: BlobId,
    blob: Vec<u8>,
) -> io::Result<Vec<Recovered>> {
    if blob.len() > Key::MAX_BLOB || network_archive::digest(&blob) != hash {
        return Err(invalid("invalid General archive address"));
    }
    // A legacy big-endian deposit length (at most 64 KiB) starts with
    // zero. A packed range starts with its authenticated count (1..64).
    if blob.first() == Some(&0) {
        return network_archive::records(&blob)?
            .into_iter()
            .map(|deposit| Sealed::recover_bound(genesis, signer, secret, deposit))
            .collect();
    }
    Key::open_segment(genesis, signer, secret, &blob, |record| {
        Sealed::reconstruct(genesis, signer, secret, record)
    })
}

impl Chat {
    pub(crate) fn export(
        &self,
        history: &History,
        dest: &Path,
        sharing: Option<(&Directory, &SigningKey)>,
    ) -> io::Result<(usize, usize)> {
        if sharing.is_some_and(|(directory, _)| directory.roster.requires_update()) {
            return Err(invalid(super::super::UPDATE));
        }
        let channel = self.channel.history();
        let mut posts: Vec<_> = channel.held_positions().collect();
        posts.sort_unstable_by_key(|(grant, seq, event)| (grant.device, *seq, *event));
        let width = u64::try_from(MAX_DEPOSITS).map_err(invalid)?;
        let mut skipped = 0;
        fs::create_dir(dest)?;
        let mut index = Zeroizing::new(Vec::new());
        let mut exported = BTreeSet::new();
        let mut range: Option<Range> = None;
        let mut previous = None;
        for &(grant, seq, id) in &posts {
            let saved = stored(indexed(history, &self.records, &id)?)?;
            if !self.archived(&id) {
                skipped += 1;
                eprintln!(
                    "Skipped General event {} at position {seq}: missing signed archive envelope or epoch grant. Try syncing with an updated peer.",
                    hex::encode(id)
                );
                continue;
            }
            let frame = saved.verify(self.genesis, &self.archive, &self.channel)?;
            let post = frame.post();
            if &post.grant != grant || post.sequence != seq {
                return Err(invalid("wrong archived position"));
            }
            let binding = frame
                .binding()
                .ok_or_else(|| invalid("missing sender binding"))?;
            if Evidence::from(binding) != self.records[&id].evidence {
                return Err(invalid("wrong archived epoch"));
            }
            if let Evidence::Grant(epoch) = self.records[&id].evidence {
                if !self.proofs.binds(&epoch, binding, seq) {
                    return Err(invalid("wrong archived sender binding"));
                }
                if let Some((directory, _)) = sharing
                    && self.evidence(directory, &id).is_none()
                {
                    skipped += 1;
                    eprintln!(
                        "Skipped General event {} at position {seq}: inconsistent sender membership history.",
                        hex::encode(id)
                    );
                    continue;
                }
                if exported.insert(epoch) {
                    let dir = dest.join("epochs");
                    if exported.len() == 1 {
                        fs::create_dir(&dir)?;
                    }
                    let proof = self.proofs.bytes(&epoch)?;
                    write(&dir.join(hex::encode(epoch)), &proof)?;
                }
            } else if let Some((directory, _)) = sharing
                && binding.controls != directory.roster.tip()
            {
                skipped += 1;
                eprintln!(
                    "Skipped General event {} at position {seq}: no proof of its original membership view.",
                    hex::encode(id)
                );
                continue;
            }
            let (secret, record) = frame.history_record()?;
            // Never pack unrelated forks, gaps, devices or epochs together.
            if range.as_ref().is_some_and(|r| {
                r.secret.as_slice() != secret
                    || r.signer != grant.signing_key
                    || seq % width == 1
                    || previous != channel.held_predecessor(&id)
            }) && let Some(done) = range.take()
            {
                done.finish(self.genesis, dest, &mut index)?;
            }
            let r = range.get_or_insert_with(|| Range {
                signer: grant.signing_key,
                secret: Zeroizing::new(*secret),
                records: Vec::new(),
                receipts: Vec::new(),
            });
            r.records.push(record);
            if sharing.is_none() {
                r.receipts.extend(frame.received().to_be_bytes());
                r.receipts.push(u8::from(self.sent.contains(&id)));
            }
            previous = Some((id, seq));
        }
        if let Some(done) = range {
            done.finish(self.genesis, dest, &mut index)?;
        }
        // A partial export without this final authenticated file cannot
        // masquerade as a shorter history.
        if let Some((directory, signer)) = sharing {
            write(
                &dest.join(share::FILE),
                &share::seal(directory, history, signer, &index)?,
            )?;
        } else {
            write(
                &dest.join(INDEX),
                &self.archive.seal_index(self.genesis, &index)?,
            )?;
        }
        #[cfg(unix)]
        fs::File::open(crate::parent_dir(dest))?.sync_all()?;
        if skipped != 0 {
            eprintln!(
                "Incomplete checkpoint: skipped {skipped} of {} General messages.",
                posts.len()
            );
        }
        Ok((posts.len() - skipped, skipped))
    }

    // Consume both scratch projections. Failed verification must never
    // leave unpublished posts or grants visible to subsequent operations.
    pub(crate) fn restore_archive(
        mut self,
        mut history: History,
        directory: &Directory,
        source: &Path,
        reader: Option<&Path>,
    ) -> io::Result<usize> {
        let (index, snapshot) = if let Some(profile) = reader {
            let (index, snapshot) = share::open(
                directory,
                &history,
                profile,
                &read(&source.join(share::FILE), share::MAX_BYTES)?,
            )?;
            (index, Some(snapshot))
        } else {
            (
                self.archive
                    .open_index(self.genesis, &read(&source.join(INDEX), MAX_INDEX)?)?,
                None,
            )
        };
        let view = snapshot.as_ref().unwrap_or(&directory.roster);
        let mut imported = BTreeSet::new();
        let mut cursor = index.as_slice();
        let start = history.extensions.len();
        let mut count = 0;
        let shared = reader.is_some();
        let time = now();
        let mut excluded = 0;
        while !cursor.is_empty() {
            // For shared data verify newer positions before their predecessors:
            // a removed writer's exact signed tips authorize the older links.
            let mut range = if shared {
                let (rest, block) = cursor
                    .split_last_chunk::<96>()
                    .ok_or_else(|| invalid("short shared range"))?;
                cursor = rest;
                block.as_slice()
            } else {
                cursor
            };
            let hash = BlobId::from_bytes(*take(&mut range)?);
            let signer = *take(&mut range)?;
            let secret = take(&mut range)?;
            if !shared {
                cursor = range;
            }
            let blob = read(&source.join(hash.to_string()), Key::MAX_BLOB)?;
            let mut segment = open_segment(self.genesis, signer, secret, hash, blob)?;
            if shared {
                segment.reverse();
            }
            for (object, inner, binding) in segment {
                let (received, delivered) = if shared {
                    (time, 0)
                } else {
                    let received = i64::from_be_bytes(*take(&mut cursor)?);
                    let [delivered] = *take(&mut cursor)?;
                    (received, delivered)
                };
                let epoch = binding.grant;
                let proof = if let Some(id) = epoch
                    && imported.insert(id)
                {
                    Some(Arc::from(read(
                        &source.join("epochs").join(hex::encode(id)),
                        share::MAX_BYTES,
                    )?))
                } else {
                    None
                };
                let post = if shared {
                    match self.channel.stage(&directory.roster, &inner, received) {
                        Ok(post) => post,
                        Err(history::Error::Unauthorized) => {
                            self.proofs
                                .check(view, &binding, object.epoch_key()?, None, proof)?;
                            excluded += 1;
                            continue;
                        }
                        Err(e) => return Err(invalid(e)),
                    }
                } else {
                    self.channel.restore(&inner, received).map_err(invalid)?
                };
                let id = post.id();
                let own = local_author(directory, history.local, &post.device());
                if object.event() != id
                    || binding.device != post.device()
                    || signer != post.signing_key()
                    || delivered > u8::from(own)
                {
                    return Err(invalid("archive does not match this device"));
                }
                if epoch.is_some() || shared {
                    self.proofs.check(
                        view,
                        &binding,
                        object.epoch_key()?,
                        Some(post.sequence()),
                        proof,
                    )?;
                    if let Some(epoch) = epoch {
                        self.proofs
                            .observe(&epoch, post.sequence(), &directory.roster);
                    }
                }
                if post.fresh() {
                    self.records.insert(
                        id,
                        Location {
                            index: history.extensions.len(),
                            evidence: Evidence::from(binding),
                        },
                    );
                    history
                        .extensions
                        .push(record(&object, received, &self.archive)?);
                    post.install();
                    count += 1;
                } else {
                    let old = stored(indexed(&history, &self.records, &id)?)?;
                    if old.archive.is_none() {
                        let upgraded = record(&object, old.received, &self.archive)?;
                        self.records.insert(
                            id,
                            Location {
                                index: history.extensions.len(),
                                evidence: Evidence::from(binding),
                            },
                        );
                        history.extensions.push(upgraded);
                    }
                }
                if delivered == 1 && self.sent.insert(id) {
                    let mut receipt = vec![RECEIPT];
                    receipt.extend(id);
                    history.extensions.push(receipt);
                }
            }
        }
        // Stage the entire input before publishing a single journal head.
        self.channel.recheck(&directory.roster).map_err(invalid)?;
        for id in imported {
            // Re-read and rehash one manifest at a time rather than holding
            // the complete grant collection while staging a long history.
            let bytes = read(
                &source.join("epochs").join(hex::encode(id)),
                share::MAX_BYTES,
            )?;
            self.proofs.persist(&id, &bytes, &directory.roster)?;
        }
        history
            .log
            .writer()?
            .append_batch(&history.extensions[start..])?;
        if excluded > 0 {
            eprintln!(
                "Skipped {excluded} General messages without current membership or removal evidence."
            );
        }
        Ok(count)
    }
}

fn take<'a, const N: usize>(bytes: &mut &'a [u8]) -> io::Result<&'a [u8; N]> {
    let (item, rest) = bytes
        .split_first_chunk()
        .ok_or_else(|| invalid("short General archive index"))?;
    *bytes = rest;
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use network_archive::{MAX_DEPOSIT, digest};
    use serde_json::Value;

    #[test]
    fn old_and_packed_blobs_restore_the_independent_signed_deposit_and_grant() {
        let vector: Value =
            serde_json::from_str(include_str!("../../../../../doc/vectors/general-seal.json"))
                .unwrap();
        let bytes = |v: &Value| hex::decode(v.as_str().unwrap()).unwrap();
        let id = |v: &Value| -> Id { bytes(v).try_into().unwrap() };
        let genesis = id(&vector["genesis"]);
        let signer = id(&vector["epoch"]["signer"]);
        let secret = id(&vector["epoch"]["secret"]);
        let grant = &vector["epoch_grant"];
        let deposit = bytes(&grant["deposit"]);
        let original = bytes(&vector["plaintext"]);
        let read = |blob: Vec<u8>| open_segment(genesis, signer, &secret, digest(&blob), blob);
        let check = |blob| {
            let mut posts = read(blob).unwrap();
            assert_eq!(posts.len(), 1);
            let (sealed, inner, binding) = posts.pop().unwrap();
            assert_eq!(
                binding.grant,
                Some(*blake3::hash(&bytes(&grant["blob"])).as_bytes())
            );
            assert_eq!(
                sealed.verify(binding.device, signer).unwrap(),
                Some(binding)
            );
            assert_eq!(sealed.deposit_bytes().unwrap(), deposit);
            assert_eq!(*inner, original);
            sealed
        };
        let old = [
            &u32::try_from(deposit.len()).unwrap().to_be_bytes()[..],
            &deposit,
        ]
        .concat();
        let post = check(old);
        let (_, mut record) = post.history_record(&original).unwrap();
        let pack = |r: &[u8]| Key::seal_segment(genesis, signer, &secret, &[r]).unwrap();
        let blob = pack(&record);
        check(blob.clone());
        assert!(
            open_segment(
                genesis,
                signer,
                &secret,
                BlobId::from_bytes([0; 32]),
                blob.clone()
            )
            .is_err()
        );
        // Even with an updated address the segment must authenticate.
        for i in [0, 1, 32, 33, blob.len() - 1] {
            let mut bad = blob.clone();
            bad[i] ^= 2;
            assert!(read(bad).is_err());
        }
        // Even an epoch holder cannot replace a signature, nonce or
        // plaintext by computing a valid new segment seal and address.
        let nonce = record.len() - original.len() - 12;
        for i in [nonce - 1, nonce, record.len() - 1] {
            record[i] ^= 1;
            assert!(read(pack(&record)).is_err());
            record[i] ^= 1;
        }
        record.resize(MAX_DEPOSIT, 0);
        assert!(read(pack(&record)).is_err());
    }

    #[test]
    fn repeated_plaintext_compresses_across_independent_content_keys() {
        let genesis = [1; 32];
        let writer = SigningKey::from_bytes(&[2; 32]);
        let signer = writer.verifying_key().to_bytes();
        let mut epochs = Epochs::default();
        // Incompressible individually; all the savings come from the batch.
        let mut inner = vec![0; 8192];
        blake3::Hasher::new().finalize_xof().fill(&mut inner);
        let posts: Vec<_> = (1..=64)
            .map(|i| {
                epochs
                    .seal_with(
                        Object::seal(genesis, [i; 32], &inner).unwrap(),
                        [3; 32],
                        [4; 32],
                        &writer,
                        u64::from(i),
                        |_, _| Ok(None),
                    )
                    .unwrap()
                    .0
            })
            .collect();
        let records: Vec<_> = posts
            .iter()
            .map(|p| p.history_record(&inner).unwrap())
            .collect();
        let secret = records[0].0;
        let refs: Vec<_> = records.iter().map(|(_, r)| r.as_slice()).collect();
        let pack = |records: &[&[u8]]| Key::seal_segment(genesis, signer, secret, records);
        assert!(pack(&[]).is_err());
        assert!(pack(&[refs[0]; 65]).is_err());
        let blob = pack(&refs).unwrap();
        assert_eq!(blob, pack(&refs).unwrap());
        assert!(blob.len() < inner.len() * posts.len() / 8);
        assert!(!blob.windows(32).any(|w| w == &inner[..32] || w == secret));
        let open =
            |genesis, signer, secret| Key::open_segment(genesis, signer, secret, &blob, |_| Ok(()));
        assert!(open([0; 32], signer, secret).is_err());
        assert!(open(genesis, [0; 32], secret).is_err());
        assert!(open(genesis, signer, &[0; 32]).is_err());
        let opened = open_segment(genesis, signer, secret, digest(&blob), blob).unwrap();
        assert_eq!(opened.len(), posts.len());
        for (original, (restored, signed, _)) in posts.iter().zip(opened) {
            assert_eq!(*signed, inner);
            assert_eq!(
                restored.deposit_bytes().unwrap(),
                original.deposit_bytes().unwrap()
            );
            assert!(restored.history_record(&signed).unwrap().0 == secret);
        }
    }
}
