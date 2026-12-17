//! General sender keys are wrapped separately for account recipients.
//! Received keys never enter the writer.
use super::*;
use crate::{
    hpke,
    network_archive::{self, MAX_DEPOSITS, packed},
};
use lalia_core::signed::{self, SigningKey, Value::*};
use ring::hkdf::{HKDF_SHA256, Salt};

const KIND: &str = "generalDeposit";
const MAX_USES: u32 = 65_536;
const RECIPIENT_WRAP: usize = 80;

#[derive(Default)]
pub struct Epochs(Option<Epoch>);

struct Epoch {
    scope: Scope,
    secret: Key,
    first: u64,
    uses: u32,
    grant: Option<Id>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub device: Id,
    pub controls: Id,
    pub handle: Id,
    pub grant: Option<Id>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    genesis: Id,
    device: Id,
    controls: Id,
}

impl Key {
    fn derive(&self, genesis: Id, info: &[&[u8]]) -> io::Result<Self> {
        let mut bytes = Zeroizing::new(vec![0; KEY_LEN]);
        Salt::new(HKDF_SHA256, &genesis)
            .extract(&self.0)
            .expand(info, HKDF_SHA256)
            .map_err(|_| invalid())?
            .fill(&mut bytes)
            .map_err(|_| invalid())?;
        Ok(Self(bytes))
    }

    fn box_key(&self, genesis: Id, handle: &Id) -> io::Result<Self> {
        self.derive(genesis, &[b"lalia/general/box-key\0", handle])
    }
}

impl Scope {
    fn handle(self, secret: &Key) -> io::Result<Id> {
        let key = secret.derive(
            self.genesis,
            &[b"lalia/general/handle\0", &self.device, &self.controls],
        )?;
        key.0.as_slice().try_into().map_err(|_| invalid())
    }
}

fn box_aad(genesis: Id, handle: Id, hash: &[u8]) -> Aad<Vec<u8>> {
    Aad::from([b"lalia/general/box\0".as_slice(), &genesis, &handle, hash].concat())
}

fn epoch_aad(object: &Object, header: &[u8]) -> Aad<Vec<u8>> {
    Aad::from(
        [
            b"lalia/general/epoch\0".as_slice(),
            &object.genesis,
            &object.event,
            digest(&SHA256, header).as_ref(),
        ]
        .concat(),
    )
}

fn recipient_info(genesis: Id, event: Id, link: &Key, header: &[u8]) -> Vec<u8> {
    [
        b"lalia/general/recipient\0".as_slice(),
        &genesis,
        &event,
        digest(&SHA256, &link.0).as_ref(),
        digest(&SHA256, header).as_ref(),
    ]
    .concat()
}

impl Epochs {
    pub fn covers(first: u64, sequence: u64) -> bool {
        sequence
            .checked_sub(first)
            .is_some_and(|n| n < u64::from(MAX_USES))
    }

    #[cfg(test)]
    pub(crate) fn seal(
        &mut self,
        object: Object,
        controls: Id,
        device: Id,
        signer: &SigningKey,
    ) -> io::Result<Sealed> {
        self.seal_with(object, controls, device, signer, 1, |_, _| Ok(None))
            .map(|(object, _)| object)
    }

    pub fn seal_with(
        &mut self,
        object: Object,
        controls: Id,
        device: Id,
        signer: &SigningKey,
        sequence: u64,
        issue: impl FnOnce(&Key, Id) -> io::Result<Option<Id>>,
    ) -> io::Result<(Sealed, Option<Id>)> {
        let scope = Scope {
            genesis: object.genesis,
            device,
            controls,
        };
        // Even after a crash or a profile restore, never resume a received
        // or persisted epoch. An offline sender doesn't need a coordinator.
        if self.0.as_ref().is_none_or(|e| {
            e.scope != scope || e.uses >= MAX_USES || !Self::covers(e.first, sequence)
        }) {
            let secret = Key::fresh()?;
            let grant = issue(&secret, scope.handle(&secret)?)?;
            self.0 = Some(Epoch {
                scope,
                secret,
                first: sequence,
                uses: 0,
                grant,
            });
        }
        let epoch = self.0.as_mut().unwrap();
        epoch.uses += 1;
        let handle = scope.handle(&epoch.secret)?;
        let hash = digest(&SHA256, &object.ciphertext);
        let mut private = Zeroizing::new(Vec::with_capacity(128));
        private.extend(device);
        private.extend(controls);
        private.extend(object.event);
        private.extend_from_slice(&object.content.0);
        let boxed = epoch
            .secret
            .box_key(scope.genesis, &handle)?
            .encrypt(box_aad(scope.genesis, handle, hash.as_ref()), &private)?;
        let header = signed::sign(
            KIND,
            &[
                Bytes(handle.to_vec()),
                Bytes(boxed),
                Bytes(hash.as_ref().to_vec()),
                Unsigned(u64::try_from(object.ciphertext.len()).map_err(|_| invalid())?),
                Array(vec![]),
                Map(epoch
                    .grant
                    .into_iter()
                    .map(|id| ("epochGrant".into(), Bytes(id.to_vec())))
                    .collect()),
            ],
            &[signer],
        )
        .map_err(|_| invalid())?;
        Ok((
            Sealed {
                object,
                archive: Some(Archive {
                    secret: Key(epoch.secret.0.clone()),
                    header,
                }),
            },
            epoch.grant,
        ))
    }
}

struct Archive {
    secret: Key,
    header: Vec<u8>,
}

struct Header {
    binding: Binding,
    event: Id,
    content: Key,
    commitment: Commitment,
}

struct Commitment {
    hash: Id,
    length: usize,
}

impl Commitment {
    fn check(&self, ciphertext: &[u8]) -> io::Result<()> {
        if !(AEAD_OVERHEAD + 1..=MAX_PACKET - WRAPPER).contains(&self.length)
            || self.length != ciphertext.len()
            || self.hash != digest(&SHA256, ciphertext).as_ref()
        {
            return Err(invalid());
        }
        Ok(())
    }
}

// All the fields a storage operator can authenticate. There is no
// recipient, archive key or decrypted event identity on this path.
struct Outer {
    handle: Id,
    grant: Option<Id>,
    boxed: Vec<u8>,
    commitment: Commitment,
}

impl Outer {
    fn verify(header: &[u8], signing_key: Id) -> io::Result<Self> {
        let signed = signed::verify(header, &[signing_key], &[]).map_err(|_| invalid())?;
        let Some(
            [
                Bytes(handle),
                Bytes(boxed),
                Bytes(hash),
                Unsigned(length),
                Array(_),
                Map(extensions),
            ],
        ) = signed.fields()
        else {
            return Err(invalid());
        };
        if signed.kind() != KIND || boxed.len() != 128 + AEAD_OVERHEAD {
            return Err(invalid());
        }
        let handle = handle.as_slice().try_into().map_err(|_| invalid())?;
        let grant = extensions
            .iter()
            .find(|(k, _)| k == "epochGrant")
            .map(|(_, value)| {
                let Bytes(id) = value else {
                    return Err(invalid());
                };
                id.as_slice().try_into().map_err(|_| invalid())
            })
            .transpose()?;
        Ok(Self {
            handle,
            grant,
            boxed: boxed.clone(),
            commitment: Commitment {
                hash: hash.as_slice().try_into().map_err(|_| invalid())?,
                length: usize::try_from(*length).map_err(|_| invalid())?,
            },
        })
    }
}

impl Archive {
    fn unbox(&self, genesis: Id, signing_key: Id) -> io::Result<Header> {
        let Outer {
            handle,
            grant,
            boxed,
            commitment,
        } = Outer::verify(&self.header, signing_key)?;
        let private = self
            .secret
            .box_key(genesis, &handle)?
            .decrypt(box_aad(genesis, handle, &commitment.hash), &boxed)?;
        let ([device, controls, event, content], []) = private.as_chunks::<32>() else {
            return Err(invalid());
        };
        let scope = Scope {
            genesis,
            device: *device,
            controls: *controls,
        };
        if scope.handle(&self.secret)? != handle {
            return Err(invalid());
        }
        let binding = Binding {
            device: *device,
            controls: *controls,
            handle,
            grant,
        };
        Ok(Header {
            binding,
            event: *event,
            content: Key(Zeroizing::new(content.to_vec())),
            commitment,
        })
    }
}

fn index_aad(genesis: Id) -> Aad<Vec<u8>> {
    Aad::from([b"lalia/general/index\0".as_slice(), &genesis].concat())
}

impl Key {
    // A deterministic seal makes identical frames agree across readers.
    // Derive the 256-bit synthetic nonce from the *encoded* frame so that
    // even different zstd encodings cannot reuse a key/nonce pair.
    fn segment_id(&self, genesis: Id, signer: Id, count: u8, frame: &[u8]) -> io::Result<Id> {
        let id = self.derive(
            genesis,
            &[
                b"lalia/general/segment-id\0",
                &signer,
                &[count],
                digest(&SHA256, frame).as_ref(),
            ],
        )?;
        id.0.as_slice().try_into().map_err(|_| invalid())
    }

    fn segment_key(&self, genesis: Id, id: &Id) -> io::Result<Key> {
        self.derive(genesis, &[b"lalia/general/segment-key\0", id])
    }

    // Count, synthetic ID (including the AEAD nonce), frame and tag.
    pub const MAX_BLOB: usize = 1 + KEY_LEN - NONCE_LEN + packed::MAX_FRAME + AEAD_OVERHEAD;

    pub fn seal_segment(
        genesis: Id,
        signer: Id,
        secret: &Id,
        records: &[&[u8]],
    ) -> io::Result<Vec<u8>> {
        let plain = Zeroizing::new(network_archive::frame(records)?);
        let frame = Zeroizing::new(packed::encode(&plain)?);
        let count = u8::try_from(records.len()).map_err(|_| invalid())?;
        let epoch = Key(Zeroizing::new(secret.to_vec()));
        let id = epoch.segment_id(genesis, signer, count, &frame)?;
        epoch.seal_frame(genesis, signer, count, id, &frame)
    }

    fn seal_frame(
        &self,
        genesis: Id,
        signer: Id,
        count: u8,
        id: Id,
        frame: &[u8],
    ) -> io::Result<Vec<u8>> {
        let key = self.segment_key(genesis, &id)?;
        let (prefix, nonce) = id.split_last_chunk::<NONCE_LEN>().ok_or_else(invalid)?;
        let sealed = key.encrypt_with_nonce(*nonce, segment_aad(genesis, signer, count), frame)?;
        Ok([&[count][..], prefix, &sealed].concat())
    }

    pub fn open_segment<T>(
        genesis: Id,
        signer: Id,
        secret: &Id,
        blob: &[u8],
        read: impl FnMut(&[u8]) -> io::Result<T>,
    ) -> io::Result<Vec<T>> {
        let (&count, bytes) = blob.split_first().ok_or_else(invalid)?;
        if !(1..=MAX_DEPOSITS).contains(&usize::from(count)) || blob.len() > Self::MAX_BLOB {
            return Err(invalid());
        }
        let id = bytes.first_chunk::<KEY_LEN>().ok_or_else(invalid)?;
        let epoch = Key(Zeroizing::new(secret.to_vec()));
        let key = epoch.segment_key(genesis, id)?;
        let frame = key.decrypt(
            segment_aad(genesis, signer, count),
            &bytes[KEY_LEN - NONCE_LEN..],
        )?;
        if epoch.segment_id(genesis, signer, count, &frame)? != *id {
            return Err(invalid());
        }
        let plain = Zeroizing::new(packed::decode(&frame)?);
        let records = network_archive::records(&plain)?;
        if records.len() != usize::from(count) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "wrong General archive deposit count",
            ));
        }
        records.into_iter().map(read).collect()
    }

    pub fn seal_number(&self, genesis: Id, handle: &Id, first: u64) -> io::Result<Vec<u8>> {
        self.derive(genesis, &[b"lalia/general/number\0", handle])?
            .encrypt(Aad::from(handle.to_vec()), &first.to_be_bytes())
    }

    pub fn open_number(&self, genesis: Id, handle: &Id, data: &[u8]) -> io::Result<u64> {
        let bytes = self
            .derive(genesis, &[b"lalia/general/number\0", handle])?
            .decrypt(Aad::from(handle.to_vec()), data)?;
        let first = u64::from_be_bytes(bytes.as_slice().try_into().map_err(|_| invalid())?);
        if first == 0 {
            return Err(invalid());
        }
        Ok(first)
    }

    pub fn seal_index(&self, genesis: Id, index: &[u8]) -> io::Result<Vec<u8>> {
        self.encrypt(index_aad(genesis), index)
    }

    pub fn open_index(&self, genesis: Id, index: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.decrypt(index_aad(genesis), index)
    }
}

fn segment_aad(genesis: Id, signer: Id, count: u8) -> Aad<Vec<u8>> {
    Aad::from(
        [
            b"lalia/general/segment\0".as_slice(),
            &genesis,
            &signer,
            &[count],
        ]
        .concat(),
    )
}

pub struct Sealed {
    object: Object,
    archive: Option<Archive>,
}

impl Sealed {
    /// Link authorization and possession of the recipient's account key
    /// are independent checks. The exporter alone cannot open either layer.
    pub fn send(
        &self,
        link: &Key,
        recipient: Option<Id>,
    ) -> io::Result<(Vec<u8>, Option<Vec<u8>>)> {
        let (Some(archive), Some(recipient)) = (&self.archive, recipient) else {
            // Legacy accounts may receive authorized text, never an epoch.
            return Ok((self.object.wrap(link)?, None));
        };
        let info = recipient_info(self.object.genesis, self.event(), link, &archive.header);
        let mut envelope = archive.secret.wrap_for(&recipient, &info)?.to_vec();
        envelope.extend_from_slice(&archive.header);
        let key = archive
            .secret
            .derive(self.object.genesis, &[b"lalia/general/hop\0", &link.0])?;
        Ok((self.object.wrap(&key)?, Some(envelope)))
    }

    pub fn receive(
        genesis: Id,
        event: Id,
        link: &Key,
        recipient: Option<&hpke::Secret>,
        packet: &[u8],
        envelope: Option<&[u8]>,
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>)> {
        let Some(envelope) = envelope else {
            return Self::open(genesis, event, link, packet, None);
        };
        let Some((secret, header)) = recipient.and_then(|recipient| {
            let (wrapper, header) = envelope.split_first_chunk::<RECIPIENT_WRAP>()?;
            let info = recipient_info(genesis, event, link, header);
            Some((Key::unwrap_for(recipient, &info, wrapper).ok()?, header))
        }) else {
            // Pre-HPKE senders used the exporter directly for the packet
            // and an optional archive. Accept only an independently
            // authenticated bare packet; never import that epoch secret.
            // A modern packet requires the derived hop key below.
            return Self::open(genesis, event, link, packet, None);
        };
        let key = secret.derive(genesis, &[b"lalia/general/hop\0", &link.0])?;
        let (object, inner) = Object::open(genesis, event, &key, packet)?;
        Ok((
            Self {
                object,
                archive: Some(Archive {
                    secret,
                    header: header.to_vec(),
                }),
            },
            inner,
        ))
    }

    pub fn open(
        genesis: Id,
        event: Id,
        key: &Key,
        packet: &[u8],
        archive: Option<&[u8]>,
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>)> {
        let (object, inner) = Object::open(genesis, event, key, packet)?;
        let archive = archive
            .map(|data| {
                let (wrapper, header) = data.split_first_chunk::<WRAPPER>().ok_or_else(invalid)?;
                let secret = Key(key.decrypt(epoch_aad(&object, header), wrapper)?);
                Ok::<_, io::Error>(Archive {
                    secret,
                    header: header.to_vec(),
                })
            })
            .transpose()?;
        Ok((Self { object, archive }, inner))
    }

    pub fn event(&self) -> Id {
        self.object.event
    }

    pub fn archived(&self) -> bool {
        self.archive.is_some()
    }

    /// Check both the outer signer and the hidden binding against the
    /// verified channelPost. No relay may replace the writer's wrapping.
    pub fn verify(&self, device: Id, signing_key: Id) -> io::Result<Option<Binding>> {
        let Some(archive) = &self.archive else {
            return Ok(None);
        };
        let object = &self.object;
        let header = archive.unbox(object.genesis, signing_key)?;
        header.commitment.check(&object.ciphertext)?;
        if header.binding.device != device
            || header.event != object.event
            || header.content.0 != object.content.0
        {
            return Err(invalid());
        }
        Ok(Some(header.binding))
    }

    pub fn epoch_key(&self) -> io::Result<&Key> {
        self.archive.as_ref().map(|a| &a.secret).ok_or_else(invalid)
    }

    /// Inside the segment seal keep the original signed header (including
    /// the boxed content key), post nonce and exact signed plaintext.
    pub fn history_record(&self, inner: &[u8]) -> io::Result<(&Id, Zeroizing<Vec<u8>>)> {
        let archive = self
            .archive
            .as_ref()
            .ok_or_else(|| io::Error::other("General post has no signed archive envelope"))?;
        let secret = archive
            .secret
            .0
            .as_slice()
            .try_into()
            .map_err(|_| invalid())?;
        let size = u16::try_from(archive.header.len()).map_err(|_| invalid())?;
        let nonce = self
            .object
            .ciphertext
            .first_chunk::<NONCE_LEN>()
            .ok_or_else(invalid)?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(
            2 + archive.header.len() + NONCE_LEN + inner.len(),
        ));
        bytes.extend(size.to_be_bytes());
        bytes.extend_from_slice(&archive.header);
        bytes.extend_from_slice(nonce);
        bytes.extend_from_slice(inner);
        Ok((secret, bytes))
    }

    #[cfg(test)]
    pub(crate) fn deposit(&self) -> io::Result<(&[u8], Vec<u8>)> {
        Ok((&self.epoch_key()?.0, self.deposit_bytes()?))
    }

    pub fn deposit_bytes(&self) -> io::Result<Vec<u8>> {
        let archive = self.archive.as_ref().ok_or_else(invalid)?;
        let size = u16::try_from(archive.header.len()).map_err(|_| invalid())?;
        let mut bytes = size.to_be_bytes().to_vec();
        bytes.extend_from_slice(&archive.header);
        bytes.extend_from_slice(&self.object.ciphertext);
        Ok(bytes)
    }

    pub fn check_deposit(signing_key: Id, handle: Id, grant: Id, bytes: &[u8]) -> io::Result<()> {
        let (header, ciphertext) = Self::split_header(bytes)?;
        let outer = Outer::verify(header, signing_key)?;
        if outer.handle != handle || outer.grant != Some(grant) {
            return Err(invalid());
        }
        outer.commitment.check(ciphertext)
    }

    pub fn from_deposit(
        genesis: Id,
        signing_key: Id,
        key: Key,
        bytes: &[u8],
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>, Binding)> {
        let (header, ciphertext) = Self::split_header(bytes)?;
        let archive = Archive {
            secret: key,
            header: header.to_vec(),
        };
        let header = archive.unbox(genesis, signing_key)?;
        Self::open_post(genesis, archive, header, ciphertext.to_vec())
    }

    #[cfg(test)]
    pub(crate) fn recover(
        genesis: Id,
        signing_key: Id,
        secret: &Id,
        deposit: &[u8],
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>)> {
        let (object, inner, _) = Self::recover_bound(genesis, signing_key, secret, deposit)?;
        Ok((object, inner))
    }

    pub fn recover_bound(
        genesis: Id,
        signing_key: Id,
        secret: &Id,
        deposit: &[u8],
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>, Binding)> {
        Self::from_deposit(
            genesis,
            signing_key,
            Key(Zeroizing::new(secret.to_vec())),
            deposit,
        )
    }

    pub fn reconstruct(
        genesis: Id,
        signing_key: Id,
        secret: &Id,
        record: &[u8],
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>, Binding)> {
        let (header, body) = Self::split_header(record)?;
        let archive = Archive {
            secret: Key(Zeroizing::new(secret.to_vec())),
            header: header.to_vec(),
        };
        let header = archive.unbox(genesis, signing_key)?;
        let (nonce, inner) = body.split_first_chunk::<NONCE_LEN>().ok_or_else(invalid)?;
        if !(1..=MAX_PACKET - OVERHEAD).contains(&inner.len()) {
            return Err(invalid());
        }
        // A reader can seal a different batch but cannot sign a new
        // deposit. Never release a reconstruction unless it reproduces
        // the writer's exact ciphertext, including nonce and tag.
        let ciphertext =
            header
                .content
                .encrypt_with_nonce(*nonce, post_aad(genesis, header.event), inner)?;
        Self::open_post(genesis, archive, header, ciphertext)
    }

    fn split_header(record: &[u8]) -> io::Result<(&[u8], &[u8])> {
        let (len, bytes) = record.split_first_chunk::<2>().ok_or_else(invalid)?;
        let (header, body) = bytes
            .split_at_checked(usize::from(u16::from_be_bytes(*len)))
            .ok_or_else(invalid)?;
        if header.len() + RECIPIENT_WRAP > 768 {
            return Err(invalid());
        }
        Ok((header, body))
    }

    fn open_post(
        genesis: Id,
        archive: Archive,
        header: Header,
        ciphertext: Vec<u8>,
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>, Binding)> {
        header.commitment.check(&ciphertext)?;
        let inner = header
            .content
            .decrypt(post_aad(genesis, header.event), &ciphertext)?;
        let sealed = Self {
            object: Object {
                genesis,
                event: header.event,
                content: header.content,
                ciphertext,
            },
            archive: Some(archive),
        };
        Ok((sealed, inner, header.binding))
    }

    pub(crate) fn wrap(&self, key: &Key) -> io::Result<(Vec<u8>, Option<Vec<u8>>)> {
        let archive = self
            .archive
            .as_ref()
            .map(|archive| {
                let aad = epoch_aad(&self.object, &archive.header);
                let mut bytes = key.encrypt(aad, &archive.secret.0)?;
                bytes.extend_from_slice(&archive.header);
                Ok::<_, io::Error>(bytes)
            })
            .transpose()?;
        Ok((self.object.wrap(key)?, archive))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use network_archive::MAX_DEPOSIT;

    const GENESIS: Id = [1; 32];
    const DEVICE: Id = [2; 32];
    const SECRET: Id = [4; 32];
    const SIGNED: &[u8] = b"private inner record";

    fn make(epochs: &mut Epochs, controls: u8, event: u8) -> Sealed {
        epochs
            .seal(
                Object::seal(GENESIS, [event; 32], SIGNED).unwrap(),
                [controls; 32],
                DEVICE,
                &SigningKey::from_bytes(&[3; 32]),
            )
            .unwrap()
    }

    fn signer() -> Id {
        SigningKey::from_bytes(&[3; 32]).verifying_key().to_bytes()
    }

    #[test]
    fn blind_deposit_excludes_both_keys_and_inner_identity() {
        let sealed = make(&mut Epochs::default(), 7, 8);
        let (secret, bytes) = sealed.deposit().unwrap();
        for private in [SIGNED, &sealed.event(), secret, &sealed.object.content.0] {
            assert!(!bytes.windows(private.len()).any(|part| part == private));
        }
    }

    fn open_segment(blob: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        Key::open_segment(GENESIS, signer(), &SECRET, blob, |record| {
            Ok(record.to_vec())
        })
    }

    #[hegel::test]
    fn packed_segments_preserve_records_and_reject_a_bit_flip(tc: TestCase) {
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(MAX_DEPOSITS));
        let records = tc.draw(
            gs::vecs(gs::binary().min_size(1).max_size(MAX_DEPOSIT))
                .min_size(count)
                .max_size(count),
        );
        let refs: Vec<_> = records.iter().map(Vec::as_slice).collect();
        let mut blob = Key::seal_segment(GENESIS, signer(), &SECRET, &refs).unwrap();
        assert!(blob.len() <= Key::MAX_BLOB);
        assert_eq!(open_segment(&blob).unwrap(), records);
        let bit = tc.draw(gs::integers::<usize>().max_value(blob.len() * 8 - 1));
        blob[bit / 8] ^= 1 << (bit % 8);
        assert!(open_segment(&blob).is_err());
    }

    #[test]
    fn a_valid_segment_tag_does_not_prove_the_synthetic_id_or_record_count() {
        let signer = signer();
        let epoch = Key(Zeroizing::new(SECRET.to_vec()));
        let frame = packed::encode(&network_archive::frame(&[SIGNED]).unwrap()).unwrap();
        let open = |count, id| {
            let blob = epoch
                .seal_frame(GENESIS, signer, count, id, &frame)
                .unwrap();
            open_segment(&blob)
        };
        let mut id = epoch.segment_id(GENESIS, signer, 1, &frame).unwrap();
        assert_eq!(open(1, id).unwrap(), [SIGNED]);
        id[0] ^= 1;
        assert!(open(1, id).is_err());

        // Bind two records in both the ID and the AAD, but encode only one.
        let id = epoch.segment_id(GENESIS, signer, 2, &frame).unwrap();
        assert!(open(2, id).is_err());
    }

    #[test]
    fn a_control_change_or_restart_retires_the_sender_secret() {
        let mut epochs = Epochs::default();
        let first = make(&mut epochs, 7, 10);
        let second = make(&mut epochs, 7, 11);
        let (secret, _) = first.deposit().unwrap();
        let old = secret.try_into().unwrap();
        let (_, bytes) = second.deposit().unwrap();
        let (object, inner) = Sealed::recover(GENESIS, signer(), &old, &bytes).unwrap();
        assert_eq!(*inner, SIGNED);
        object.verify(DEVICE, signer()).unwrap();
        assert_eq!(object.event(), [11; 32]);
        for next in [
            make(&mut epochs, 8, 12),
            make(&mut epochs, 7, 13),
            make(&mut Epochs::default(), 7, 14),
        ] {
            let (_, bytes) = next.deposit().unwrap();
            assert!(Sealed::recover(GENESIS, signer(), &old, &bytes).is_err());
        }
    }

    #[test]
    fn the_last_permitted_deposit_uses_the_old_key_and_the_next_rotates() {
        let mut epochs = Epochs::default();
        let first = make(&mut epochs, 7, 10);
        // The counter records completed uses, not the next ordinal.
        epochs.0.as_mut().unwrap().uses = 65_535;
        let last = make(&mut epochs, 7, 11);
        let next = make(&mut epochs, 7, 12);
        let (secret, _) = first.deposit().unwrap();
        let old = secret.try_into().unwrap();
        assert!(Sealed::recover(GENESIS, signer(), &old, &last.deposit().unwrap().1).is_ok());
        assert!(Sealed::recover(GENESIS, signer(), &old, &next.deposit().unwrap().1).is_err());
    }

    #[test]
    fn recovering_a_later_own_position_cannot_extend_an_epoch() {
        let mut epochs = Epochs::default();
        let mut seal = |sequence: u64| {
            epochs
                .seal_with(
                    Object::seal(GENESIS, [7; 32], SIGNED).unwrap(),
                    [8; 32],
                    DEVICE,
                    &SigningKey::from_bytes(&[3; 32]),
                    sequence,
                    |_, handle| Ok(Some(handle)),
                )
                .unwrap()
                .1
                .unwrap()
        };
        let initial = seal(42);
        assert_eq!(seal(42 + 65_535), initial);
        assert_ne!(seal(42 + 65_536), initial);
        assert_eq!(seal(u64::MAX - 1), seal(u64::MAX));
    }

    #[test]
    fn legacy_exporter_packets_keep_the_text_but_not_the_epoch() {
        let post = make(&mut Epochs::default(), 5, 7);
        let reader = hpke::Secret::generate().unwrap();
        let link = Key::fresh().unwrap();
        let (packet, envelope) = post.wrap(&link).unwrap();
        for recipient in [None, Some(&reader)] {
            let (bare, inner) = Sealed::receive(
                GENESIS,
                post.event(),
                &link,
                recipient,
                &packet,
                envelope.as_deref(),
            )
            .unwrap();
            assert_eq!(*inner, SIGNED);
            assert!(!bare.archived());
        }
    }

    #[test]
    fn even_the_link_key_cannot_open_a_different_accounts_packet() {
        let post = make(&mut Epochs::default(), 5, 7);
        let reader = hpke::Secret::generate().unwrap();
        let former = hpke::Secret::generate().unwrap();
        let link = Key::fresh().unwrap();
        let (packet, envelope) = post.send(&link, Some(reader.public())).unwrap();
        let read = |key, recipient, archive| {
            Sealed::receive(
                GENESIS,
                post.event(),
                key,
                Some(recipient),
                &packet,
                archive,
            )
        };
        assert!(read(&link, &former, envelope.as_deref()).is_err());
        assert!(read(&link, &reader, None).is_err());
        let other = Key::fresh().unwrap();
        assert!(read(&other, &reader, envelope.as_deref()).is_err());
        let (opened, plaintext) = read(&link, &reader, envelope.as_deref()).unwrap();
        opened.verify(DEVICE, signer()).unwrap();
        assert_eq!(*plaintext, SIGNED);
        assert_eq!(opened.deposit().unwrap().1, post.deposit().unwrap().1);
        let (legacy, bare) = post.send(&link, None).unwrap();
        assert!(bare.is_none());
        assert_eq!(
            *Object::open(GENESIS, post.event(), &link, &legacy)
                .unwrap()
                .1,
            SIGNED
        );
    }

    #[test]
    fn relays_preserve_deposits_without_exposing_either_wrapper() {
        let mut epochs = Epochs::default();
        let first = make(&mut epochs, 7, 10);
        let (secret, deposit) = first.deposit().unwrap();
        for private in [secret, &[10; 32], SIGNED] {
            assert!(!deposit.windows(private.len()).any(|w| w == private));
        }
        let a = Key::fresh().unwrap();
        let b = Key::fresh().unwrap();
        let (packet, archive) = first.wrap(&a).unwrap();
        let open = |key, bytes: &[u8], envelope: &[u8]| {
            Sealed::open(GENESIS, first.event(), key, bytes, Some(envelope))
        };
        let archive = archive.unwrap();
        assert!(archive.len() <= 768);
        let (relay, _) = open(&a, &packet, &archive).unwrap();
        relay.verify(DEVICE, signer()).unwrap();
        assert!(relay.verify([7; 32], signer()).is_err());
        assert!(relay.verify(DEVICE, [0; 32]).is_err());
        let (next, forwarded) = relay.wrap(&b).unwrap();
        let forwarded = forwarded.unwrap();
        assert_ne!(archive[..WRAPPER], forwarded[..WRAPPER]);
        assert!(open(&b, &next, &archive).is_err());
        let (reader, _) = open(&b, &next, &forwarded).unwrap();
        assert_eq!(reader.deposit().unwrap().1, deposit);
        let other = make(&mut epochs, 7, 11).wrap(&b).unwrap();
        assert!(open(&b, &next, &other.1.unwrap()).is_err());
        let mut tampered = deposit;
        *tampered.last_mut().unwrap() ^= 1;
        assert!(Sealed::recover(GENESIS, signer(), secret.try_into().unwrap(), &tampered).is_err());
    }
}
