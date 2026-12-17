//! Link-independent General storage. Only the member path below has a
//! profile, a history key, or access to the inner post.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::network) struct Entry {
    digest: Id,
    length: u64,
    device: Id,
    signer: Id,
    manifest: Option<Id>,
}

pub(in crate::network) fn deposit_address(genesis: Id, bytes: &[u8]) -> io::Result<Id> {
    signed::hash(
        "generalDeposit",
        &Array(vec![Bytes(genesis.to_vec()), Bytes(bytes.to_vec())]),
    )
    .map_err(invalid)
}

/// Authenticate at the historical frontier. A holder needs a current
/// writer for new custody, but a reader can recover a witnessed prefix.
/// Never use a listing to supply the signer or device.
pub(in crate::network) struct Epoch<'a> {
    grant: Verified<'a>,
    handle: Id,
    manifest: Entry,
}

impl<'a> Epoch<'a> {
    pub(in crate::network) fn missing(roster: &Roster, bytes: &[u8]) -> io::Result<Option<Id>> {
        unknown(roster, bytes)
    }

    pub(in crate::network) fn verify(roster: &Roster, bytes: &'a [u8]) -> io::Result<Self> {
        let (grant, _) = verify(EPOCH, roster, bytes)?;
        let handle = *grant.payload.first_chunk().ok_or_else(short)?;
        let manifest = Entry {
            digest: address(bytes),
            length: bytes.len() as u64,
            device: grant.issuer,
            signer: grant.signer,
            manifest: None,
        };
        Ok(Self {
            grant,
            handle,
            manifest,
        })
    }

    pub(in crate::network) fn manifest(&self) -> Entry {
        self.manifest
    }

    pub(in crate::network) fn current(&self, roster: &Roster) -> bool {
        self.grant.view.genesis == roster.pin().genesis
            && roster.grants().iter().any(|g| {
                g.device == self.grant.issuer
                    && g.signing_key == self.grant.signer
                    && roster.permits_general(g)
            })
    }

    pub(in crate::network) fn deposit(&self, bytes: &[u8]) -> io::Result<Entry> {
        Sealed::check_deposit(self.grant.signer, self.handle, self.manifest.digest, bytes)?;
        let digest = deposit_address(self.grant.view.genesis, bytes)?;
        Ok(Entry {
            digest,
            length: bytes.len() as u64,
            manifest: Some(self.manifest.digest),
            ..self.manifest
        })
    }

    fn open(&self, reader: &Reader, bytes: &[u8]) -> io::Result<(Sealed, Zeroizing<Vec<u8>>)> {
        // Unlike a hop regrant, a blind copy can only be read through
        // the certified historical slot. No local-writer exception.
        let recipient = self
            .grant
            .audience
            .accounts
            .get(&reader.account)
            .and_then(|(_, public)| reader.keys.get(public))
            .ok_or_else(|| invalid("no certified local General slot"))?;
        let key = self.grant.key(reader.account, recipient)?;
        let (post, inner, binding) =
            Sealed::from_deposit(self.grant.view.genesis, self.grant.signer, key, bytes)?;
        if binding.device != self.grant.issuer
            || binding.controls != self.grant.view.tip
            || binding.handle != self.handle
            || binding.grant != Some(self.manifest.digest)
        {
            return Err(invalid("incorrect General deposit binding"));
        }
        Ok((post, inner))
    }
}

#[derive(Clone)]
pub(in crate::network) struct Deposit {
    pub(in crate::network) manifest: Arc<[u8]>,
    pub(in crate::network) deposit: Vec<u8>,
}

// The member can still explain a signed retirement from a local witness
// after the writer loses permission to make new deposits. Only return
// ciphertext for current, relayable posts.
pub(in crate::network) struct LocalRecord {
    pub parent: Entry,
    pub object: Entry,
    pub copy: Option<Deposit>,
}

impl Chat {
    fn storage_member(&self, directory: &Directory) -> bool {
        directory.genesis() == self.genesis
            && directory
                .local_grant(self.local)
                .is_some_and(|g| directory.roster.permits_general(&g))
    }

    #[cfg(test)]
    pub(in crate::network) fn storage_copy(
        &self,
        history: &History,
        directory: &Directory,
        id: Id,
    ) -> io::Result<Option<Deposit>> {
        Ok(self
            .storage_record(history, directory, id)?
            .and_then(|r| r.copy))
    }

    pub(in crate::network) fn storage_record(
        &self,
        history: &History,
        directory: &Directory,
        id: Id,
    ) -> io::Result<Option<LocalRecord>> {
        if !self.storage_member(directory) {
            return Ok(None);
        }
        let Some(Evidence::Grant(grant)) = self.evidence(directory, &id) else {
            return Ok(None);
        };
        let manifest = self.proofs.bytes(&grant)?;
        let saved = stored(indexed(history, &self.records, &id)?)?;
        let (sealed, _) = saved.open(self.genesis, &self.archive)?;
        let deposit = sealed.deposit_bytes()?;
        let epoch = Epoch::verify(&directory.roster, &manifest)?;
        let parent = epoch.manifest();
        let object = epoch.deposit(&deposit)?;
        let offer = epoch.current(&directory.roster) && self.channel.offers(&directory.roster, &id);
        Ok(Some(LocalRecord {
            parent,
            object,
            copy: offer.then_some(Deposit { manifest, deposit }),
        }))
    }

    pub(in crate::network) fn import_storage(
        &mut self,
        history: &mut History,
        directory: &Directory,
        expected: Entry,
        copy: Deposit,
    ) -> io::Result<(Ack, bool)> {
        if !self.storage_member(directory) {
            return Ok(rejected());
        }
        let Some(reader) = self.proofs.reader.as_ref().filter(|r| {
            directory
                .local_grant(self.local)
                .is_some_and(|g| g.account == r.account && g.device == r.device)
        }) else {
            return Ok(rejected());
        };
        if Some(address(&copy.manifest)) != expected.manifest {
            return Ok(rejected());
        }
        let Ok(missing) = Epoch::missing(&directory.roster, &copy.manifest) else {
            return Ok(rejected());
        };
        if let Some(control) = missing {
            return Ok((
                Ack::Deferred {
                    reason: format!("Missing General control {}.", hex::encode(control)),
                },
                false,
            ));
        }
        let Ok(epoch) = Epoch::verify(&directory.roster, &copy.manifest) else {
            return Ok(rejected());
        };
        if epoch.deposit(&copy.deposit).ok() != Some(expected) {
            return Ok(rejected());
        }
        let Ok((post, inner)) = epoch.open(reader, &copy.deposit) else {
            return Ok(rejected());
        };
        self.accept(
            history,
            directory,
            &inner,
            Origin::History(post, copy.manifest),
            now(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{
        configure_fixture as configure, existing_identity,
        general::tests::{message, reopen},
    };

    #[test]
    fn only_a_certified_reader_can_admit_a_blind_copy_and_it_never_settles_a_send() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let pin = tmp.path().join("pin");
        configure(&alice, &["create".into(), "127.0.0.1:4511".into()])?;
        let a = existing_identity(&alice)?.public();
        let (initial, signer) = Directory::load(&alice, a)?;
        let old = {
            let (mut log, mut writer) = reopen(&alice, &initial, &signer);
            writer.submit(&mut log, &initial, &signer, message("before membership"))?;
            *writer.feed.ids().next_back().unwrap()
        };
        fs::write(&pin, serde_json::to_vec(&initial.roster.pin())?)?;
        configure(
            &bob,
            &["request".into(), "127.0.0.1:4512".into(), pin.into()],
        )?;
        configure(
            &alice,
            &["invite".into(), bob.join("network.request").into()],
        )?;
        let (directory, _) = Directory::load(&alice, a)?;
        let root =
            SigningKey::from_bytes(&fs::read(alice.join("network.root"))?.try_into().unwrap());
        let roster = &directory.roster;
        let (mut log, mut writer) = reopen(&alice, &directory, &signer);
        let text = "Only an actual reader sees this synthetic message";
        writer.submit(&mut log, &directory, &signer, message(text))?;
        let event = *writer.feed.ids().next_back().unwrap();
        let copy = writer.storage_copy(&log, &directory, event)?.unwrap();
        let previous = writer.storage_copy(&log, &directory, old)?.unwrap();
        let (sealed, inner) = stored(indexed(&log, &writer.records, &event)?)?
            .open(writer.genesis, &writer.archive)?;
        let (secret, _) = sealed.history_record(&inner)?;
        assert_eq!(copy.deposit, sealed.deposit_bytes()?);
        for bytes in [&*copy.manifest, copy.deposit.as_slice()] {
            for private in [text.as_bytes(), &event, secret, inner.as_slice()] {
                assert!(!bytes.windows(private.len()).any(|part| part == private));
            }
        }
        // No local secret is supplied to this verifier.
        let epoch = Epoch::verify(roster, &copy.manifest)?;
        let entry = epoch.deposit(&copy.deposit)?;
        assert_eq!(entry.manifest, Some(epoch.manifest().digest));
        assert!(epoch.deposit(&previous.deposit).is_err());
        assert!(Epoch::verify(&initial.roster, &copy.manifest).is_err());
        let missing = Epoch::missing(&initial.roster, &copy.manifest)?.unwrap();
        assert!(roster.has_control(&missing));
        assert_eq!(Epoch::missing(roster, &copy.manifest)?, None);
        assert!(matches!(
            writer.import_storage(&mut log, &initial, entry, copy.clone())?,
            (Ack::Deferred { .. }, false)
        ));
        let mut oversized = copy.deposit.clone();
        oversized[..2].copy_from_slice(&689u16.to_be_bytes());
        assert!(epoch.deposit(&oversized).is_err());
        assert!(epoch.deposit(&[0; 65_537]).is_err());
        let other = tmp.path().join("other");
        configure(&other, &["create".into(), "127.0.0.1:4513".into()])?;
        let (unrelated, _) = Directory::load(&other, existing_identity(&other)?.public())?;
        assert!(Epoch::verify(&unrelated.roster, &copy.manifest).is_err());
        for i in [0, 2, copy.deposit.len() - 1] {
            let mut corrupt = copy.deposit.clone();
            corrupt[i] ^= 1;
            assert!(epoch.deposit(&corrupt).is_err());
        }
        let mut corrupt = copy.manifest.to_vec();
        *corrupt.last_mut().unwrap() ^= 1;
        assert!(Epoch::verify(roster, &corrupt).is_err());
        assert!(matches!(
            writer.import_storage(&mut log, &directory, entry, copy.clone())?,
            (Ack::Accepted { .. }, false)
        ));
        assert!(writer.unsent(&event));
        drop(log);
        drop(writer);
        let (log, mut writer) = reopen(&alice, &directory, &signer);
        assert!(writer.unsent(&event));

        let b = existing_identity(&bob)?.public();
        let reader_key =
            SigningKey::from_bytes(&fs::read(bob.join("network.device"))?.try_into().unwrap());
        let (mut received, mut reader) = reopen(&bob, &directory, &reader_key);
        let prior = Epoch::verify(roster, &previous.manifest)?.deposit(&previous.deposit)?;
        assert!(matches!(
            reader.import_storage(&mut received, &directory, prior, previous)?,
            (Ack::Rejected { .. }, false)
        ));
        assert!(!reader.channel.contains(&old));
        let guest = directory.local_grant(b).unwrap();
        let relabel = |item: Entry| Entry {
            device: guest.device,
            signer: guest.signing_key,
            ..item
        };
        let mut removed = directory.clone();
        removed.roster = roster.remove(&root, guest.account, &[]).unwrap();
        for (view, offered) in [(&directory, relabel(entry)), (&removed, entry)] {
            assert!(matches!(
                reader.import_storage(&mut received, view, offered, copy.clone())?,
                (Ack::Rejected { .. }, false)
            ));
        }
        assert!(!reader.channel.contains(&event));
        // A certified author can sign a valid envelope and wrap a real
        // message under a grant that starts *after* its inner sequence.
        let device = directory.local_grant(a).unwrap().device;
        let (late, grant) = Epochs::default().seal_with(
            Object::seal(writer.genesis, event, &inner)?,
            roster.tip(),
            device,
            &signer,
            3,
            |key, handle| {
                writer
                    .proofs
                    .issue(roster, &signer, device, 3, key, handle)
                    .map(Some)
            },
        )?;
        let grant = grant.unwrap();
        let late = Deposit {
            manifest: writer.proofs.bytes(&grant)?,
            deposit: late.deposit_bytes()?,
        };
        let late_entry = Epoch::verify(roster, &late.manifest)?.deposit(&late.deposit)?;
        assert!(matches!(
            reader.import_storage(&mut received, &directory, late_entry, late)?,
            (Ack::Deferred { .. }, false)
        ));
        assert!(!reader.channel.contains(&event));
        assert!(!reader.proofs.contains(&grant));
        for fresh in [true, false] {
            let (ack, changed) =
                reader.import_storage(&mut received, &directory, entry, copy.clone())?;
            assert!(matches!(ack, Ack::Accepted { .. }));
            assert_eq!(changed, fresh);
        }
        let link = Key::fresh()?;
        let packet = writer
            .release(&log, &directory, b, event, &link, true)?
            .unwrap();
        let (post, inner) = Sealed::receive(
            directory.genesis(),
            event,
            &link,
            reader.proofs.recipient(),
            &packet.packet,
            packet.archive.as_deref(),
        )?;
        assert!(matches!(
            reader.accept(
                &mut received,
                &directory,
                &inner,
                Origin::Remote(post, packet.epoch),
                now()
            )?,
            (Ack::Accepted { .. }, false)
        ));
        drop(received);
        let (mut received, mut reader) = reopen(&bob, &directory, &reader_key);
        assert_eq!(reader.feed.ids().copied().collect::<Vec<_>>(), [event]);
        let forwarded = reader.storage_copy(&received, &directory, event)?.unwrap();
        assert_eq!(forwarded.deposit, copy.deposit);
        assert_eq!(forwarded.manifest, copy.manifest);
        assert!(reader.storage_copy(&received, &removed, event)?.is_none());
        reader.submit(
            &mut received,
            &directory,
            &reader_key,
            message("witnessed before removal"),
        )?;
        let witnessed = *reader.feed.ids().next_back().unwrap();
        let saved = reader
            .storage_copy(&received, &directory, witnessed)?
            .unwrap();
        let (heads, _) = roster
            .removal_heads_with_names(guest.account, &[reader.channel.history()], None)
            .map_err(invalid)?;
        let mut witnessed_cut = directory.clone();
        witnessed_cut.roster = roster.remove(&root, guest.account, &heads).unwrap();
        let prior = Epoch::verify(&witnessed_cut.roster, &saved.manifest)?;
        assert!(!prior.current(&witnessed_cut.roster));
        let prior_entry = prior.deposit(&saved.deposit)?;
        let mut log = log;
        writer.channel.recheck(&removed.roster).map_err(invalid)?;
        assert!(!matches!(
            writer.import_storage(&mut log, &removed, prior_entry, saved.clone())?,
            (Ack::Accepted { .. }, _)
        ));
        writer
            .channel
            .recheck(&witnessed_cut.roster)
            .map_err(invalid)?;
        assert!(matches!(
            writer.import_storage(&mut log, &witnessed_cut, prior_entry, saved)?,
            (Ack::Accepted { .. }, true)
        ));
        let local = writer
            .storage_record(&log, &witnessed_cut, witnessed)?
            .unwrap();
        assert!(local.copy.is_none());
        assert_eq!(local.object, prior_entry);
        assert_eq!(local.parent.digest, prior_entry.manifest.unwrap());
        fs::remove_file(
            bob.join("network.epochs")
                .join(hex::encode(epoch.manifest().digest)),
        )?;
        assert!(reader.storage_copy(&received, &directory, event).is_err());
        Ok(())
    }
}
