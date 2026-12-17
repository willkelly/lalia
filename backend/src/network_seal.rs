//! Ordinary General posts. Only the first 60 bytes change across hops:
//! wrap nonce | encrypted content key | tag | post nonce | encrypted post | tag.
//! Genesis and event ID are supplied by the enclosing protocol.
use crate::{
    publication::{publish, stage},
    transport,
};
use iroh::{EndpointId, endpoint::Connection};
use lalia_core::{history::Id, signed::SigningKey};
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey},
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};
use zeroize::{Zeroize, Zeroizing};

mod epoch;
pub use epoch::{Binding, Epochs, Sealed};
pub mod direct;
pub mod frame;

/// Wipe owned string values, including unrecognized fields. This does
/// not cover keys or earlier allocations made by the JSON parser.
pub fn wipe(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(text) => text.zeroize(),
        Value::Array(values) => values.iter_mut().for_each(wipe),
        Value::Object(fields) => fields.values_mut().for_each(wipe),
        _ => {}
    }
}

const ARCHIVE: &str = "network.archive";
const KEY_LEN: usize = 32;
pub(crate) const AEAD_OVERHEAD: usize = NONCE_LEN + 16;
const WRAPPER: usize = KEY_LEN + AEAD_OVERHEAD;
const OVERHEAD: usize = WRAPPER + AEAD_OVERHEAD;
const MAX_PACKET: usize = 30 * 1024;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid encrypted General post")
}

pub fn random(bytes: &mut [u8]) -> io::Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| io::Error::other("cannot obtain secure randomness"))
}

pub struct Key(Zeroizing<Vec<u8>>);

/// Direction of this hop, independent of who dialled or authored the post.
pub enum Direction {
    Send,
    Receive,
}

impl Key {
    #[cfg(feature = "storage-trial")]
    pub fn storage_trial(key: &SigningKey) -> Self {
        Self(Zeroizing::new(
            blake3::derive_key("lalia synthetic storage trial", key.as_bytes()).to_vec(),
        ))
    }

    pub fn command_history(key: &SigningKey) -> Self {
        Self(Zeroizing::new(
            blake3::derive_key("lalia local command history", key.as_bytes()).to_vec(),
        ))
    }

    pub fn direct(key: &SigningKey) -> Self {
        Self(Zeroizing::new(
            blake3::derive_key("lalia local direct text", key.as_bytes()).to_vec(),
        ))
    }

    pub fn direct_head(key: &SigningKey) -> Self {
        Self(Zeroizing::new(
            blake3::derive_key("lalia local direct head", key.as_bytes()).to_vec(),
        ))
    }

    pub fn courier(key: &SigningKey) -> Self {
        Self(Zeroizing::new(
            blake3::derive_key("lalia local courier spool", key.as_bytes()).to_vec(),
        ))
    }

    pub fn seal_direct(&self, genesis: Id, data: &[u8]) -> io::Result<Vec<u8>> {
        self.encrypt(Aad::from(genesis.to_vec()), data)
    }

    pub fn open_direct(&self, genesis: Id, data: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.decrypt(Aad::from(genesis.to_vec()), data)
    }

    pub fn seal_local_frame(&self, genesis: Id, previous: Id, data: &[u8]) -> io::Result<Vec<u8>> {
        self.encrypt(frame_aad(genesis, previous), data)
    }

    pub fn open_local_frame(
        &self,
        genesis: Id,
        previous: Id,
        data: &[u8],
    ) -> io::Result<Zeroizing<Vec<u8>>> {
        self.decrypt(frame_aad(genesis, previous), data)
    }

    pub fn seal_note_copy(&self, genesis: Id, copy: &[u8]) -> io::Result<Vec<u8>> {
        self.encrypt(note_copy_aad(genesis), copy)
    }

    pub fn open_note_copy(&self, genesis: Id, data: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.decrypt(note_copy_aad(genesis), data)
    }

    pub fn seal_edit_token(&self, genesis: Id, edit: &[u8]) -> io::Result<Vec<u8>> {
        self.encrypt(edit_aad(genesis), edit)
    }

    pub fn open_edit_token(&self, genesis: Id, data: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.decrypt(edit_aad(genesis), data)
    }

    pub fn fresh() -> io::Result<Self> {
        let mut bytes = Zeroizing::new(vec![0; KEY_LEN]);
        random(&mut bytes)?;
        Ok(Self(bytes))
    }

    pub fn wrap_for(&self, recipient: &Id, info: &[u8]) -> io::Result<[u8; 80]> {
        crate::hpke::wrap(
            recipient,
            info,
            self.0.as_slice().try_into().map_err(|_| invalid())?,
        )
    }

    pub fn unwrap_for(
        recipient: &crate::hpke::Secret,
        info: &[u8],
        bytes: &[u8; 80],
    ) -> io::Result<Self> {
        Ok(Self(Zeroizing::new(
            recipient.unwrap(info, bytes)?.to_vec(),
        )))
    }

    pub fn create(dir: &Path) -> io::Result<()> {
        let path = dir.join(ARCHIVE);
        let key = Self::fresh()?;
        publish(&path, stage(&path, &key.0)?)
    }

    pub fn load(dir: &Path) -> io::Result<Self> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(KEY_LEN + 1));
        File::open(dir.join(ARCHIVE))?
            .take(33)
            .read_to_end(&mut bytes)?;
        if bytes.len() != KEY_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid network archive key length",
            ));
        }
        Ok(Self(bytes))
    }

    pub fn link(
        connection: &Connection,
        genesis: Id,
        local: EndpointId,
        direction: Direction,
    ) -> io::Result<Self> {
        if connection.alpn() != transport::ALPN {
            return Err(io::Error::other("General posts require full chat"));
        }
        let remote = connection.remote_id();
        if local == remote {
            return Err(invalid());
        }
        let (sender, receiver) = match direction {
            Direction::Send => (local, remote),
            Direction::Receive => (remote, local),
        };
        let context = [genesis, *sender.as_bytes(), *receiver.as_bytes()].concat();
        let mut bytes = Zeroizing::new(vec![0; KEY_LEN]);
        connection
            .export_keying_material(&mut bytes, b"EXPORTER-lalia-general-wrap", &context)
            .map_err(|_| io::Error::other("cannot derive General link key"))?;
        Ok(Self(bytes))
    }

    fn cipher(&self) -> io::Result<LessSafeKey> {
        UnboundKey::new(&CHACHA20_POLY1305, &self.0)
            .map(LessSafeKey::new)
            .map_err(|_| invalid())
    }

    fn encrypt(&self, aad: Aad<Vec<u8>>, plaintext: &[u8]) -> io::Result<Vec<u8>> {
        let mut nonce = [0; NONCE_LEN];
        random(&mut nonce)?;
        self.encrypt_with_nonce(nonce, aad, plaintext)
    }

    // Only for a fresh key/nonce pair or reproducing an existing ciphertext.
    fn encrypt_with_nonce(
        &self,
        nonce: [u8; NONCE_LEN],
        aad: Aad<Vec<u8>>,
        plaintext: &[u8],
    ) -> io::Result<Vec<u8>> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(AEAD_OVERHEAD + plaintext.len()));
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(plaintext);
        let tag = self
            .cipher()?
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                aad,
                &mut bytes[NONCE_LEN..],
            )
            .map_err(|_| io::Error::other("cannot encrypt General post"))?;
        bytes.extend_from_slice(tag.as_ref());
        Ok(std::mem::take(&mut *bytes))
    }

    fn decrypt(&self, aad: Aad<Vec<u8>>, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let (nonce, body) = sealed
            .split_first_chunk::<NONCE_LEN>()
            .ok_or_else(invalid)?;
        let mut bytes = Zeroizing::new(body.to_vec());
        let len = self
            .cipher()?
            .open_in_place(Nonce::assume_unique_for_key(*nonce), aad, &mut bytes)
            .map_err(|_| invalid())?
            .len();
        bytes.truncate(len);
        Ok(bytes)
    }
}

fn frame_aad(genesis: Id, previous: Id) -> Aad<Vec<u8>> {
    Aad::from([b"lalia/local/frame\0".as_slice(), &genesis, &previous].concat())
}

fn edit_aad(genesis: Id) -> Aad<Vec<u8>> {
    Aad::from([b"lalia/general/local-edit\0".as_slice(), &genesis].concat())
}

fn note_copy_aad(genesis: Id) -> Aad<Vec<u8>> {
    Aad::from([b"lalia/general/note-copy\0".as_slice(), &genesis].concat())
}

fn post_aad(genesis: Id, event: Id) -> Aad<Vec<u8>> {
    Aad::from([b"lalia/general/post\0".as_slice(), &genesis, &event].concat())
}

fn wrap_aad(genesis: Id, event: Id, ciphertext: &[u8]) -> Aad<Vec<u8>> {
    Aad::from(
        [
            b"lalia/general/wrap\0".as_slice(),
            &genesis,
            &event,
            digest(&SHA256, ciphertext).as_ref(),
        ]
        .concat(),
    )
}

pub struct Object {
    genesis: Id,
    event: Id,
    content: Key,
    ciphertext: Vec<u8>,
}

impl Object {
    pub fn seal(genesis: Id, event: Id, signed: &[u8]) -> io::Result<Self> {
        if !(1..=MAX_PACKET - OVERHEAD).contains(&signed.len()) {
            return Err(invalid());
        }
        let content = Key::fresh()?;
        let ciphertext = content.encrypt(post_aad(genesis, event), signed)?;
        Ok(Self {
            genesis,
            event,
            content,
            ciphertext,
        })
    }

    pub fn wrap(&self, key: &Key) -> io::Result<Vec<u8>> {
        let aad = wrap_aad(self.genesis, self.event, &self.ciphertext);
        let mut packet = key.encrypt(aad, &self.content.0)?;
        packet.extend_from_slice(&self.ciphertext);
        Ok(packet)
    }

    /// The caller must verify the signature and exact event ID before use.
    pub fn open(
        genesis: Id,
        event: Id,
        key: &Key,
        packet: &[u8],
    ) -> io::Result<(Self, Zeroizing<Vec<u8>>)> {
        if !(OVERHEAD + 1..=MAX_PACKET).contains(&packet.len()) {
            return Err(invalid());
        }
        let (wrapper, ciphertext) = packet.split_at(WRAPPER);
        let content = Key(key.decrypt(wrap_aad(genesis, event, ciphertext), wrapper)?);
        let signed = content.decrypt(post_aad(genesis, event), ciphertext)?;
        let object = Self {
            genesis,
            event,
            content,
            ciphertext: ciphertext.to_vec(),
        };
        Ok((object, signed))
    }
}

#[cfg(test)]
mod tests {
    use super::Direction::{Receive, Send};
    use super::*;
    use crate::hpke;
    use serde_json::Value;
    use std::fs;
    use tempfile::tempdir;

    const GENESIS: Id = [1; 32];
    const EVENT: Id = [2; 32];
    const POST: &[u8] = b"signed General post";

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../doc/vectors/general-seal.json")).unwrap()
    }

    fn bytes(value: &Value) -> Vec<u8> {
        hex::decode(value.as_str().unwrap()).unwrap()
    }

    #[test]
    fn independent_sender_deposit_matches_local_envelope_and_recovery() {
        let v = vectors();
        let epoch = &v["epoch"];
        let genesis = bytes(&v["genesis"]).try_into().unwrap();
        let event = bytes(&v["event"]).try_into().unwrap();
        let archive = Key(Zeroizing::new(bytes(&v["archive_key"])));
        let device = bytes(&epoch["device"]).try_into().unwrap();
        let signer = bytes(&epoch["signer"]).try_into().unwrap();
        let packet = bytes(&v["archive_packet"]);
        let envelope = bytes(&epoch["local_envelope"]);
        let (local, inner) =
            Sealed::open(genesis, event, &archive, &packet, Some(&envelope)).unwrap();
        local.verify(device, signer).unwrap();
        assert_eq!(*inner, bytes(&v["plaintext"]));
        let (secret, mut deposit) = local.deposit().unwrap();
        assert_eq!(secret, bytes(&epoch["secret"]));
        assert_eq!(deposit, bytes(&epoch["deposit"]));
        let secret = secret.try_into().unwrap();
        let (restored, recovered) = Sealed::recover(genesis, signer, secret, &deposit).unwrap();
        restored.verify(device, signer).unwrap();
        assert_eq!(recovered, inner);
        assert_eq!(restored.event(), event);
        let last_signature_byte = 1 + usize::from(u16::from_be_bytes([deposit[0], deposit[1]]));
        deposit[last_signature_byte] ^= 1;
        assert!(Sealed::recover(genesis, signer, secret, &deposit).is_err());
    }

    #[test]
    fn independent_live_hop_opens_and_pins_both_randomized_send_wrappers() {
        let v = vectors();
        let epoch = &v["epoch"];
        let hop = &v["hop"];
        let genesis = bytes(&v["genesis"]).try_into().unwrap();
        let event = bytes(&v["event"]).try_into().unwrap();
        let link = Key(Zeroizing::new(bytes(&v["link_key"])));
        let recipient =
            hpke::Secret::from_bytes(bytes(&hop["recipient_secret"]).try_into().unwrap());
        assert_eq!(recipient.public().as_slice(), bytes(&hop["recipient"]));
        let envelope = bytes(&hop["envelope"]);
        let (received, inner) = Sealed::receive(
            genesis,
            event,
            &link,
            Some(&recipient),
            &bytes(&hop["packet"]),
            Some(&envelope),
        )
        .unwrap();
        received
            .verify(
                bytes(&epoch["device"]).try_into().unwrap(),
                bytes(&epoch["signer"]).try_into().unwrap(),
            )
            .unwrap();
        assert_eq!(*inner, bytes(&v["plaintext"]));
        let (secret, deposit) = received.deposit().unwrap();
        assert_eq!(secret, bytes(&epoch["secret"]));
        assert_eq!(deposit, bytes(&epoch["deposit"]));

        // Check send against the independent context and packet key, without
        // relying on receive to reconstruct either of them.
        let (packet, sent) = received.send(&link, Some(recipient.public())).unwrap();
        let sent = sent.unwrap();
        let (wrapper, header) = sent.split_first_chunk::<80>().unwrap();
        assert_eq!(header, &envelope[80..]);
        let unwrapped = recipient.unwrap(&bytes(&hop["info"]), wrapper).unwrap();
        assert_eq!(unwrapped.as_slice(), secret);
        let key = Key(Zeroizing::new(bytes(&hop["packet_key"])));
        let (object, plaintext) = Object::open(genesis, event, &key, &packet).unwrap();
        assert_eq!(object.ciphertext, bytes(&v["post"]));
        assert_eq!(plaintext, inner);
    }

    #[test]
    fn independent_live_hop_binds_recipient_link_header_and_writer() {
        let v = vectors();
        let hop = &v["hop"];
        let genesis = bytes(&v["genesis"]).try_into().unwrap();
        let event = bytes(&v["event"]).try_into().unwrap();
        let link = Key(Zeroizing::new(bytes(&v["link_key"])));
        let recipient =
            hpke::Secret::from_bytes(bytes(&hop["recipient_secret"]).try_into().unwrap());
        let packet = bytes(&hop["packet"]);
        let mut envelope = bytes(&hop["envelope"]);
        let read = |link, recipient, envelope: Option<&[u8]>| {
            Sealed::receive(genesis, event, link, recipient, &packet, envelope)
        };
        let other = hpke::Secret::from_bytes(bytes(&hop["ephemeral_secret"]).try_into().unwrap());
        assert!(read(&link, Some(&other), Some(&envelope)).is_err());
        assert!(read(&link, None, Some(&envelope)).is_err());
        assert!(read(&link, Some(&recipient), None).is_err());
        let wrong_link = Key(Zeroizing::new(bytes(&v["archive_key"])));
        assert!(read(&wrong_link, Some(&recipient), Some(&envelope)).is_err());

        // Changing the signature breaks the HPKE context. Rewrapping for
        // that exact header restores the context but not the signature.
        *envelope.last_mut().unwrap() ^= 1;
        assert!(read(&link, Some(&recipient), Some(&envelope)).is_err());
        let rewrapped = bytes(&hop["bad_signature"]);
        assert_eq!(rewrapped[80..], envelope[80..]);
        let (received, _) = read(&link, Some(&recipient), Some(&rewrapped)).unwrap();
        let device = bytes(&v["epoch"]["device"]).try_into().unwrap();
        let signer = bytes(&v["epoch"]["signer"]).try_into().unwrap();
        assert!(received.verify(device, signer).is_err());
    }

    #[test]
    fn independent_archive_and_link_packets_share_one_authenticated_post() {
        let v = vectors();
        let genesis = bytes(&v["genesis"]).try_into().unwrap();
        let event = bytes(&v["event"]).try_into().unwrap();
        let post = bytes(&v["post"]);
        assert_eq!(post_aad(genesis, event).as_ref(), bytes(&v["post_aad"]));
        assert_eq!(
            wrap_aad(genesis, event, &post).as_ref(),
            bytes(&v["wrap_aad"])
        );
        let archive = Key(Zeroizing::new(bytes(&v["archive_key"])));
        let link = Key(Zeroizing::new(bytes(&v["link_key"])));
        for (key, packet) in [(&archive, &v["archive_packet"]), (&link, &v["link_packet"])] {
            let (object, plaintext) = Object::open(genesis, event, key, &bytes(packet)).unwrap();
            assert_eq!(*plaintext, bytes(&v["plaintext"]));
            assert_eq!(*object.content.0, bytes(&v["content_key"]));
            assert_eq!(object.ciphertext, post);
            assert_eq!(object.wrap(&link).unwrap()[60..], post);
        }
        for case in ["wrapper", "post", "rewrapped_post"] {
            let packet = bytes(&v["reject_link"][case]);
            assert!(
                Object::open(genesis, event, &link, &packet).is_err(),
                "{case}"
            );
        }
    }

    #[test]
    fn rewrap_preserves_the_post_but_not_the_wrapper() {
        let a = Key::fresh().unwrap();
        let b = Key::fresh().unwrap();
        let post = Object::seal(GENESIS, EVENT, POST).unwrap();
        let other = Object::seal(GENESIS, EVENT, POST).unwrap();
        assert!(post.content.0 != other.content.0);
        assert_ne!(post.ciphertext[..NONCE_LEN], other.ciphertext[..NONCE_LEN]);

        let packet = post.wrap(&a).unwrap();
        let (received, signed) = Object::open(GENESIS, EVENT, &a, &packet).unwrap();
        assert_eq!(&*signed, POST);
        let retry = received.wrap(&a).unwrap();
        let forwarded = received.wrap(&b).unwrap();
        assert_ne!(retry[..NONCE_LEN], packet[..NONCE_LEN]);
        assert_eq!(retry[WRAPPER..], packet[WRAPPER..]);
        assert_eq!(forwarded[WRAPPER..], packet[WRAPPER..]);
        assert!(Object::open(GENESIS, EVENT, &a, &forwarded).is_err());
        let (_, signed) = Object::open(GENESIS, EVENT, &b, &forwarded).unwrap();
        assert_eq!(&*signed, POST);
    }

    #[test]
    fn rejects_every_modified_byte_and_incomplete_or_extended_packets() {
        let key = Key::fresh().unwrap();
        let mut packet = Object::seal(GENESIS, EVENT, POST)
            .unwrap()
            .wrap(&key)
            .unwrap();
        for i in 0..packet.len() {
            assert!(Object::open(GENESIS, EVENT, &key, &packet[..i]).is_err());
            packet[i] ^= 1;
            assert!(
                Object::open(GENESIS, EVENT, &key, &packet).is_err(),
                "byte {i}"
            );
            packet[i] ^= 1;
        }
        packet.push(0);
        assert!(Object::open(GENESIS, EVENT, &key, &packet).is_err());
    }

    #[test]
    fn each_layer_authenticates_its_context_independently() {
        let key = Key::fresh().unwrap();
        let mut post = Object::seal(GENESIS, EVENT, POST).unwrap();
        let packet = post.wrap(&key).unwrap();
        let (wrapper, ciphertext) = packet.split_at(WRAPPER);
        for (genesis, event) in [([3; 32], EVENT), (GENESIS, [3; 32])] {
            assert!(Object::open(genesis, event, &key, &packet).is_err());
            assert!(
                key.decrypt(wrap_aad(genesis, event, ciphertext), wrapper)
                    .is_err()
            );

            // A peer with the wrapping key can produce a valid wrapper in
            // another context. The original post must still fail to open.
            post.genesis = genesis;
            post.event = event;
            let rewrapped = post.wrap(&key).unwrap();
            assert!(Object::open(genesis, event, &key, &rewrapped).is_err());
        }
        post.genesis = GENESIS;
        post.event = EVENT;
        for i in [0, NONCE_LEN, ciphertext.len() - 1] {
            post.ciphertext[i] ^= 1;
            let aad = wrap_aad(GENESIS, EVENT, &post.ciphertext);
            assert!(key.decrypt(aad, wrapper).is_err());
            let rewrapped = post.wrap(&key).unwrap();
            assert!(Object::open(GENESIS, EVENT, &key, &rewrapped).is_err());
            post.ciphertext[i] ^= 1;
        }
    }

    #[test]
    fn bounds_apply_to_the_whole_packet() {
        let key = Key::fresh().unwrap();
        for len in [1, 30_720 - 88] {
            let signed = vec![7; len];
            let packet = Object::seal(GENESIS, EVENT, &signed)
                .unwrap()
                .wrap(&key)
                .unwrap();
            assert_eq!(packet.len(), len + 88);
            let (_, opened) = Object::open(GENESIS, EVENT, &key, &packet).unwrap();
            assert_eq!(*opened, signed);
        }
        for len in [0, 30_720 - 88 + 1] {
            let signed = vec![7; len];
            assert!(Object::seal(GENESIS, EVENT, &signed).is_err());

            // Even a peer with valid keys cannot bypass the receive limit.
            let content = Key::fresh().unwrap();
            let ciphertext = content.encrypt(post_aad(GENESIS, EVENT), &signed).unwrap();
            let aad = wrap_aad(GENESIS, EVENT, &ciphertext);
            let mut packet = key.encrypt(aad, &content.0).unwrap();
            packet.extend(ciphertext);
            assert!(Object::open(GENESIS, EVENT, &key, &packet).is_err());
        }
    }

    #[test]
    fn archive_key_is_private_persistent_and_never_replaced() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("network.archive");
        assert!(Key::load(dir.path()).is_err());
        Key::create(dir.path()).unwrap();
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(metadata.len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(metadata.permissions().mode() & 0o077, 0);
        }
        let key = Key::load(dir.path()).unwrap();
        assert!(Key::create(dir.path()).is_err());
        assert!(Key::load(dir.path()).unwrap().0 == key.0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let other = tempdir().unwrap();
        Key::create(other.path()).unwrap();
        assert!(Key::load(other.path()).unwrap().0 != key.0);
        for len in [0, 31, 33, 4096] {
            fs::write(&path, vec![0; len]).unwrap();
            assert!(Key::load(dir.path()).is_err());
            assert!(Key::create(dir.path()).is_err());
        }
    }

    #[tokio::test]
    async fn exporter_requires_full_chat_and_matches_only_for_one_direction_and_network() {
        async fn endpoint(seed: &Value) -> iroh::Endpoint {
            let key = iroh::SecretKey::from_bytes(&bytes(seed).try_into().unwrap());
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .secret_key(key)
                .alpns(transport::alpns())
                .bind()
                .await
                .unwrap()
        }

        let v = vectors();
        let genesis = bytes(&v["genesis"]).try_into().unwrap();
        let exporter = &v["exporter"];
        let a = endpoint(&exporter["a_seed"]).await;
        let b = endpoint(&exporter["b_seed"]).await;
        let connect = async |alpn| {
            let (outgoing, incoming) = tokio::join!(a.connect(b.addr(), alpn), async {
                b.accept().await.unwrap().await
            });
            (outgoing.unwrap(), incoming.unwrap())
        };
        let (outgoing, incoming) = connect(transport::ALPN).await;
        let expected = |direction: &str| {
            let mut key = [0; 32];
            let label = exporter["label"].as_str().unwrap().as_bytes();
            outgoing
                .export_keying_material(&mut key, label, &bytes(&exporter[direction]))
                .unwrap();
            key
        };
        let ab = expected("a_to_b");
        let ba = expected("b_to_a");
        assert_ne!(ab, ba);
        assert_eq!(*Key::link(&outgoing, genesis, a.id(), Send).unwrap().0, ab);
        assert_eq!(
            *Key::link(&incoming, genesis, b.id(), Receive).unwrap().0,
            ab
        );
        assert_eq!(*Key::link(&incoming, genesis, b.id(), Send).unwrap().0, ba);
        assert_eq!(
            *Key::link(&outgoing, genesis, a.id(), Receive).unwrap().0,
            ba
        );
        assert!(Key::link(&outgoing, genesis, b.id(), Send).is_err());
        assert!(Key::link(&incoming, genesis, a.id(), Receive).is_err());
        assert_ne!(
            *Key::link(&incoming, [3; 32], b.id(), Receive).unwrap().0,
            ab
        );
        let (_, another) = connect(transport::ALPN).await;
        assert_ne!(
            *Key::link(&another, genesis, b.id(), Receive).unwrap().0,
            ab
        );
        let (text, other) = connect(transport::TEXT_ALPN).await;
        assert!(Key::link(&text, genesis, a.id(), Send).is_err());
        assert!(Key::link(&other, genesis, b.id(), Receive).is_err());
    }
}
