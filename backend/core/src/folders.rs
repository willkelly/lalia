//! Transient folder offers for an authenticated, encrypted link. The driver
//! supplies the certified author, a fresh verifier challenge and the exact
//! next update number. No part of a listing grants access on another link.
//!
//! Wire: a [`crate::live`] frame on topic `folders`, payload domain
//! `lalia/folders/manifest`. The payload is the manifest. No manifest means
//! no offer. A manifest is a root name, a u16 count, then that many entries:
//! path, u64 size, plaintext digest, ciphertext digest and key. All integers
//! are big-endian, strings are u16 byte lengths followed by UTF-8, and both
//! digests and the key are exactly 32 bytes. For feature-aware subscribers
//! a signed `80 01` prefix (impossible name length) indicates automatic
//! publishing. The policy is not part of the file revision or approval.
//! A negotiated `80 02` in place of the inline listing (after any policy)
//! introduces a [`pages::Root`]: u8-length name and directory descriptor.
//!
//! A local approval uses the same manifest on topic `folders/approval`,
//! with the local binding in the challenge field and sequence zero.
use crate::{
    files,
    history::{Id, channel::FileObject},
    live::Topic,
    signed::SigningKey,
};
use zeroize::Zeroizing;

pub mod pages;

const TOPIC: Topic = Topic {
    name: "folders",
    payload_domain: "lalia/folders/manifest",
};
const APPROVAL: Topic = Topic {
    name: "folders/approval",
    ..TOPIC
};

pub const MAX_WIRE: usize = 2 * 1024 * 1024;
const MAX_FILES: usize = 4096;
const MAX_PATH_BYTES: usize = 1024 * 1024;
pub const MAX_DEPTH: u8 = 32;
const AUTOMATIC: [u8; 2] = [0x80, 1];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    pub name: String,
    /// Strictly increasing UTF-8 paths, relative to the root.
    pub entries: Vec<Entry>,
}

/// Only page-aware consumers can accept a root without all its entries.
/// Keep the inline-only API fail-closed for callers that need a complete
/// listing before they can reconcile a local copy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Manifest {
    Inline(Listing),
    Paged(pages::Root),
}

/// An outgoing offer borrows its already reviewed content. A subscriber
/// must either receive all of this revision or a signed withdrawal.
#[derive(Clone, Copy)]
pub enum Offer<'a> {
    Inline(&'a Listing),
    Paged(&'a pages::Root),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Support {
    Legacy,
    LargeFiles,
    Pages,
}

impl Support {
    pub fn sign(
        self,
        key: &SigningKey,
        genesis: Id,
        endpoint: Id,
        challenge: Id,
        sequence: u64,
        offer: Option<(Offer<'_>, bool)>,
    ) -> Result<Vec<u8>, Error> {
        let inline = match offer {
            Some((Offer::Paged(root), automatic)) if self == Self::Pages => {
                return root.sign(key, genesis, endpoint, challenge, sequence, automatic);
            }
            Some((Offer::Inline(listing), automatic)) if self != Self::Legacy => {
                Some((listing, automatic))
            }
            Some((Offer::Inline(listing), _))
                if listing
                    .entries
                    .iter()
                    .all(|entry| entry.file.size <= 8 << 30) =>
            {
                Some((listing, false))
            }
            _ => None,
        };
        sign(key, genesis, endpoint, challenge, sequence, inline)
    }
}

impl Manifest {
    fn unpack(bytes: &[u8]) -> Result<Self, Error> {
        match bytes.strip_prefix(&pages::PAGED) {
            Some(root) => pages::Root::unpack(root).map(Self::Paged),
            None => Listing::unpack(bytes).map(Self::Inline),
        }
    }

    fn inline(self) -> Result<Listing, Error> {
        match self {
            Self::Inline(listing) => Ok(listing),
            Self::Paged(_) => Err(Error::InvalidListing),
        }
    }

    pub fn restore(
        signing_key: Id,
        genesis: Id,
        endpoint: Id,
        binding: Id,
        bytes: &[u8],
    ) -> Result<Self, Error> {
        Self::unpack(authenticate(
            APPROVAL,
            signing_key,
            genesis,
            endpoint,
            binding,
            0,
            bytes,
        )?)
    }

    pub fn verify(
        signing_key: Id,
        genesis: Id,
        endpoint: Id,
        challenge: Id,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<Option<(Self, bool)>, Error> {
        let manifest = authenticate(
            TOPIC,
            signing_key,
            genesis,
            endpoint,
            challenge,
            sequence,
            bytes,
        )?;
        if manifest.is_empty() {
            return Ok(None);
        }
        let automatic = manifest.strip_prefix(&AUTOMATIC);
        let listing = Self::unpack(automatic.unwrap_or(manifest))?;
        Ok(Some((listing, automatic.is_some())))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub path: String,
    pub file: FileObject,
    /// BLAKE3 of the complete plaintext.
    pub digest: Id,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidListing,
    Limit,
    InvalidSignature,
}

/// A visible, safe root name or single path component.
pub fn component(name: &str) -> bool {
    files::valid_filename(name)
        && !name.starts_with('.')
        && !name.contains(crate::publication_control)
}

impl Listing {
    fn checked_len(&self) -> Result<usize, Error> {
        if self.entries.len() > MAX_FILES {
            return Err(Error::Limit);
        }
        if !component(&self.name) || !self.entries.is_sorted_by(|a, b| a.path < b.path) {
            return Err(Error::InvalidListing);
        }
        let mut paths = 0;
        let mut total = 0_u64;
        for Entry { path, file, .. } in &self.entries {
            total = total.checked_add(file.size).ok_or(Error::Limit)?;
            if file.size > FileObject::MAX_SIZE
                || total > i64::MAX as u64
                || path.len() > MAX_PATH_BYTES - paths
            {
                return Err(Error::Limit);
            }
            paths += path.len();
            if !path
                .split('/')
                .enumerate()
                .all(|(i, s)| i <= usize::from(MAX_DEPTH) && component(s))
            {
                return Err(Error::InvalidListing);
            }
            // A file and its descendant need not be adjacent ("a", "a!", "a/b").
            for (end, _) in path.match_indices('/') {
                if self
                    .entries
                    .binary_search_by(|e| e.path.as_str().cmp(&path[..end]))
                    .is_ok()
                {
                    return Err(Error::InvalidListing);
                }
            }
        }
        Ok(2 + self.name.len() + 2 + self.entries.len() * (2 + 8 + 3 * 32) + paths)
    }

    fn pack(&self) -> Result<Vec<u8>, Error> {
        self.pack_offer(false)
    }

    fn pack_offer(&self, automatic: bool) -> Result<Vec<u8>, Error> {
        let len = self.checked_len()? + if automatic { AUTOMATIC.len() } else { 0 };
        if len + 64 > MAX_WIRE {
            return Err(Error::Limit);
        }
        // Reserve the signature too so appending it never reallocates keys.
        let mut bytes = Vec::with_capacity(len + 64);
        if automatic {
            bytes.extend(AUTOMATIC);
        }
        let length = |n| {
            u16::try_from(n)
                .map(u16::to_be_bytes)
                .map_err(|_| Error::Limit)
        };
        bytes.extend(length(self.name.len())?);
        bytes.extend(self.name.as_bytes());
        bytes.extend(length(self.entries.len())?);
        for Entry { path, file, digest } in &self.entries {
            bytes.extend(length(path.len())?);
            bytes.extend(path.as_bytes());
            bytes.extend(file.size.to_be_bytes());
            bytes.extend(digest);
            bytes.extend(file.ciphertext);
            bytes.extend(file.key);
        }
        Ok(bytes)
    }

    fn unpack(mut bytes: &[u8]) -> Result<Self, Error> {
        fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], Error> {
            let (value, rest) = bytes.split_first_chunk().ok_or(Error::InvalidListing)?;
            *bytes = rest;
            Ok(*value)
        }
        fn text(bytes: &mut &[u8]) -> Result<String, Error> {
            let len = usize::from(u16::from_be_bytes(take(bytes)?));
            let (value, rest) = bytes.split_at_checked(len).ok_or(Error::InvalidListing)?;
            *bytes = rest;
            str::from_utf8(value)
                .map(str::to_owned)
                .map_err(|_| Error::InvalidListing)
        }

        let name = text(&mut bytes)?;
        let count = usize::from(u16::from_be_bytes(take(&mut bytes)?));
        if count > MAX_FILES {
            return Err(Error::Limit);
        }
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let path = text(&mut bytes)?;
            let size = u64::from_be_bytes(take(&mut bytes)?);
            let digest = take(&mut bytes)?;
            let file = FileObject {
                ciphertext: take(&mut bytes)?,
                key: take(&mut bytes)?,
                size,
            };
            entries.push(Entry { path, file, digest });
        }
        if !bytes.is_empty() {
            return Err(Error::InvalidListing);
        }
        let listing = Self { name, entries };
        listing.checked_len()?;
        Ok(listing)
    }
}

/// Stable across links. Includes all names and file material, even a rekey
/// of otherwise identical content.
pub fn revision(listing: &Listing) -> Result<Id, Error> {
    Ok(TOPIC.digest(&Zeroizing::new(listing.pack()?)))
}

/// Bind a reviewed listing to its local source for later restoration.
pub fn approve(
    key: &SigningKey,
    genesis: Id,
    endpoint: Id,
    binding: Id,
    listing: &Listing,
) -> Result<Vec<u8>, Error> {
    APPROVAL
        .sign(key, genesis, endpoint, binding, 0, listing.pack()?)
        .map_err(|_| Error::Limit)
}

/// A local approval always contains a manifest, even for an empty folder.
pub fn restore(
    signing_key: Id,
    genesis: Id,
    endpoint: Id,
    binding: Id,
    bytes: &[u8],
) -> Result<Listing, Error> {
    Manifest::restore(signing_key, genesis, endpoint, binding, bytes)?.inline()
}

/// The returned frame contains file keys. Send it only to the intended peer.
pub fn sign(
    key: &SigningKey,
    genesis: Id,
    endpoint: Id,
    challenge: Id,
    sequence: u64,
    listing: Option<(&Listing, bool)>,
) -> Result<Vec<u8>, Error> {
    let manifest = listing
        .map(|(listing, automatic)| listing.pack_offer(automatic))
        .transpose()?
        .unwrap_or_default();
    TOPIC
        .sign(key, genesis, endpoint, challenge, sequence, manifest)
        .map_err(|_| Error::Limit)
}

/// Authenticate the whole frame before parsing any names or file keys.
pub fn verify(
    signing_key: Id,
    genesis: Id,
    endpoint: Id,
    challenge: Id,
    sequence: u64,
    bytes: &[u8],
) -> Result<Option<(Listing, bool)>, Error> {
    Manifest::verify(signing_key, genesis, endpoint, challenge, sequence, bytes)?
        .map(|(manifest, automatic)| Ok((manifest.inline()?, automatic)))
        .transpose()
}

fn authenticate(
    topic: Topic,
    signing_key: Id,
    genesis: Id,
    endpoint: Id,
    challenge: Id,
    sequence: u64,
    bytes: &[u8],
) -> Result<&[u8], Error> {
    if bytes.len() > MAX_WIRE {
        return Err(Error::Limit);
    }
    topic
        .verify(signing_key, genesis, endpoint, challenge, sequence, bytes)
        .map_err(|_| Error::InvalidSignature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::HEXLOWER;

    const GENESIS: Id = [2; 32];
    const ENDPOINT: Id = [3; 32];
    const CHALLENGE: Id = [4; 32];
    const SEQUENCE: u64 = 0x0102030405060708;

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[1; 32])
    }

    fn entry(path: &str) -> Entry {
        Entry {
            path: path.into(),
            digest: [5; 32],
            file: FileObject {
                ciphertext: [6; 32],
                size: 8 << 30,
                key: [7; 32],
            },
        }
    }

    fn tree() -> Listing {
        Listing {
            name: "Café".into(),
            entries: vec![entry("a/b")],
        }
    }

    fn send(listing: Option<&Listing>) -> Result<Vec<u8>, Error> {
        sign(
            &key(),
            GENESIS,
            ENDPOINT,
            CHALLENGE,
            SEQUENCE,
            listing.map(|l| (l, false)),
        )
    }

    fn receive(bytes: &[u8]) -> Result<Option<Listing>, Error> {
        verify(
            key().verifying_key().to_bytes(),
            GENESIS,
            ENDPOINT,
            CHALLENGE,
            SEQUENCE,
            bytes,
        )
        .map(|offer| {
            offer.map(|(listing, automatic)| {
                assert!(!automatic);
                listing
            })
        })
    }

    #[test]
    fn authenticated_paged_roots_are_not_partial_inline_listings() {
        let root = pages::Root {
            name: "Café".into(),
            metadata: vec![],
            directory: pages::Link {
                hash: [5; 32],
                count: 133,
                files: 1_000_000,
                bytes: 1_000_000_000_001,
                paths: 24_000_000,
                depth: 2,
            },
        };
        // Python struct.pack(">QQQQB", ...) and hashlib.sha256.
        assert_eq!(
            HEXLOWER.encode(&root.revision().unwrap()),
            "528e595a7c14d61b59d7149a429b4ac742b893a044092ed58fcef5e7167c64bd"
        );
        let author = key().verifying_key().to_bytes();
        let open =
            |wire: &[u8]| Manifest::verify(author, GENESIS, ENDPOINT, CHALLENGE, SEQUENCE, wire);
        let paged = Manifest::Paged(root.clone());
        for support in [Support::Legacy, Support::LargeFiles, Support::Pages] {
            let frame = support
                .sign(
                    &key(),
                    GENESIS,
                    ENDPOINT,
                    CHALLENGE,
                    SEQUENCE,
                    Some((Offer::Paged(&root), true)),
                )
                .unwrap();
            if support == Support::Pages {
                assert_eq!(open(&frame), Ok(Some((paged.clone(), true))));
            } else {
                assert_eq!(receive(&frame), Ok(None));
                assert_eq!(frame, send(None).unwrap());
            }
        }
        for automatic in [false, true] {
            let mut wire = root
                .sign(&key(), GENESIS, ENDPOINT, CHALLENGE, SEQUENCE, automatic)
                .unwrap();
            assert_eq!(open(&wire), Ok(Some((paged.clone(), automatic))));
            assert_eq!(receive(&wire), Err(Error::InvalidListing));
            assert_eq!(
                Manifest::verify(author, GENESIS, ENDPOINT, CHALLENGE, SEQUENCE + 1, &wire),
                Err(Error::InvalidSignature)
            );
            let last = wire.len() - 65;
            wire[last] ^= 1;
            assert_eq!(open(&wire), Err(Error::InvalidSignature));
        }
        let saved = root.approve(&key(), GENESIS, ENDPOINT, CHALLENGE).unwrap();
        assert_eq!(
            Manifest::restore(author, GENESIS, ENDPOINT, CHALLENGE, &saved),
            Ok(paged)
        );
        assert_eq!(
            Manifest::restore(author, GENESIS, ENDPOINT, [9; 32], &saved),
            Err(Error::InvalidSignature)
        );
        assert!(restore(author, GENESIS, ENDPOINT, CHALLENGE, &saved).is_err());
        assert_eq!(
            Manifest::verify(author, GENESIS, ENDPOINT, CHALLENGE, 0, &saved),
            Err(Error::InvalidSignature)
        );
        assert_eq!(open(&send(None).unwrap()), Ok(None));
        assert_eq!(
            open(&send(Some(&tree())).unwrap()),
            Ok(Some((Manifest::Inline(tree()), false)))
        );

        let original = &saved[..saved.len() - 64];
        let future = pages::Root {
            metadata: vec![0, 0, 0, 1, 0, 2, 11, 12],
            ..root.clone()
        };
        let frame = future
            .approve(&key(), GENESIS, ENDPOINT, CHALLENGE)
            .unwrap();
        let Manifest::Paged(decoded) =
            Manifest::restore(author, GENESIS, ENDPOINT, CHALLENGE, &frame).unwrap()
        else {
            panic!()
        };
        assert_ne!(decoded.revision(), root.revision());
        assert_eq!(
            decoded
                .approve(&key(), GENESIS, ENDPOINT, CHALLENGE)
                .unwrap(),
            frame
        );
        let mut hidden = original.to_vec();
        hidden[3] = b'.';
        let mut empty = original.to_vec();
        empty[40..48].fill(0);
        for bad in [
            hidden,
            empty,
            [original, &[0, 0, 128, 1, 0, 0]].concat(),
            [original, &[0, 1, 0, 1, 0, 0]].concat(),
            [original, &[0]].concat(),
            original[..original.len() - 1].to_vec(),
        ] {
            let wire = TOPIC
                .sign(&key(), GENESIS, ENDPOINT, CHALLENGE, SEQUENCE, bad)
                .unwrap();
            assert_eq!(open(&wire), Err(Error::InvalidListing));
        }
    }

    #[test]
    fn automatic_publication_is_authenticated_separately_from_the_revision() {
        let listing = tree();
        let wire = sign(
            &key(),
            GENESIS,
            ENDPOINT,
            CHALLENGE,
            SEQUENCE,
            Some((&listing, true)),
        )
        .unwrap();
        let open = |bytes: &[u8]| {
            verify(
                key().verifying_key().to_bytes(),
                GENESIS,
                ENDPOINT,
                CHALLENGE,
                SEQUENCE,
                bytes,
            )
        };
        assert_eq!(open(&wire), Ok(Some((listing, true))));
        assert_eq!(open(&wire[AUTOMATIC.len()..]), Err(Error::InvalidSignature));
    }

    #[test]
    fn independent_vectors_distinguish_a_listing_an_empty_folder_and_no_offer() {
        // Python struct.pack / hashlib.sha256 and OpenSSL Ed25519.
        let mut listing = tree();
        assert_eq!(
            HEXLOWER.encode(&revision(&listing).unwrap()),
            "e6254a0f44a6ecbc59a98b8d920b187cd5daf3bc5ed37b459b813cd39a32060d"
        );
        let wire = send(Some(&listing)).unwrap();
        assert_eq!(
            HEXLOWER.encode(&wire),
            concat!(
                "0005436166c3a900010003612f620000000200000000",
                "0505050505050505050505050505050505050505050505050505050505050505",
                "0606060606060606060606060606060606060606060606060606060606060606",
                "0707070707070707070707070707070707070707070707070707070707070707",
                "e2069328d856cc844c0f17e375e0c1569026a856b061df9ca4a8549426c52ecc",
                "d5a2fe35910a3107ace19dad5d83a4e095c715f60b9c03dcceb4ff4f47b57206"
            )
        );
        assert_eq!(receive(&wire).unwrap().as_ref(), Some(&listing));
        listing.entries.clear();
        assert_eq!(receive(&send(Some(&listing)).unwrap()), Ok(Some(listing)));
        let absent = send(None).unwrap();
        assert_eq!(
            HEXLOWER.encode(&absent),
            concat!(
                "73710f15ab08a530fdb56aaa3932372841f8b029c858ca3bc0aa4ad39def1cd9",
                "71ec6e09adf8d9d3de3b4ddfe45a7461d46857cbe2fdfeaa7581709ee9c6de04"
            )
        );
        assert_eq!(receive(&absent), Ok(None));
    }

    #[test]
    fn local_approvals_and_live_updates_cannot_substitute_for_each_other() {
        let author = key().verifying_key().to_bytes();
        let binding = CHALLENGE;
        let listing = tree();
        let saved = approve(&key(), GENESIS, ENDPOINT, binding, &listing).unwrap();
        let live = sign(
            &key(),
            GENESIS,
            ENDPOINT,
            binding,
            0,
            Some((&listing, false)),
        )
        .unwrap();
        assert_eq!(
            restore(author, GENESIS, ENDPOINT, binding, &saved),
            Ok(listing)
        );
        assert_eq!(
            restore(author, GENESIS, ENDPOINT, [8; 32], &saved),
            Err(Error::InvalidSignature)
        );
        assert_eq!(
            restore(author, GENESIS, ENDPOINT, binding, &live),
            Err(Error::InvalidSignature)
        );
        assert_eq!(
            verify(author, GENESIS, ENDPOINT, binding, 0, &saved),
            Err(Error::InvalidSignature)
        );
        let absent = APPROVAL
            .sign(&key(), GENESIS, ENDPOINT, binding, 0, vec![])
            .unwrap();
        assert_eq!(
            restore(author, GENESIS, ENDPOINT, binding, &absent),
            Err(Error::InvalidListing)
        );
    }

    #[test]
    fn only_the_exact_author_link_and_update_can_authenticate_a_frame() {
        let author = key().verifying_key().to_bytes();
        let other = SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes();
        for listing in [Some(tree()), None] {
            let mut wire = send(listing.as_ref()).unwrap();
            for (key, genesis, endpoint, challenge, sequence) in [
                (other, GENESIS, ENDPOINT, CHALLENGE, SEQUENCE),
                (author, other, ENDPOINT, CHALLENGE, SEQUENCE),
                (author, GENESIS, other, CHALLENGE, SEQUENCE),
                (author, GENESIS, ENDPOINT, other, SEQUENCE),
                (author, GENESIS, ENDPOINT, CHALLENGE, SEQUENCE - 1),
                (author, GENESIS, ENDPOINT, CHALLENGE, SEQUENCE + (1 << 32)),
            ] {
                assert_eq!(
                    verify(key, genesis, endpoint, challenge, sequence, &wire),
                    Err(Error::InvalidSignature)
                );
            }
            wire[0] ^= 1;
            assert_eq!(receive(&wire), Err(Error::InvalidSignature));
        }
        assert!(receive(&[0; 63]).is_err());
        assert_eq!(receive(&vec![0; MAX_WIRE + 1]), Err(Error::Limit));
    }

    #[test]
    fn revision_survives_reconnection_but_commits_to_every_file_field() {
        let listing = tree();
        let original = revision(&listing).unwrap();
        let challenge = [11; 32];
        let renewed = sign(
            &key(),
            GENESIS,
            ENDPOINT,
            challenge,
            0,
            Some((&listing, false)),
        )
        .unwrap();
        assert_ne!(renewed, send(Some(&listing)).unwrap());
        let received = verify(
            key().verifying_key().to_bytes(),
            GENESIS,
            ENDPOINT,
            challenge,
            0,
            &renewed,
        )
        .unwrap()
        .unwrap();
        assert_eq!(revision(&received.0), Ok(original));
        let mut changed = listing.clone();
        changed.name.push('s');
        assert_ne!(revision(&changed).unwrap(), original);
        for change in [
            |e: &mut Entry| e.path.push('s'),
            |e: &mut Entry| e.digest[0] ^= 1,
            |e: &mut Entry| e.file.size -= 1,
            |e: &mut Entry| e.file.ciphertext[0] ^= 1,
            |e: &mut Entry| e.file.key[0] ^= 1,
        ] {
            let mut changed = listing.clone();
            change(&mut changed.entries[0]);
            assert_ne!(revision(&changed).unwrap(), original);
        }
    }

    #[test]
    fn even_signed_malformed_manifests_are_rejected() {
        // Bypass local validation, as a remote signer can.
        let reject = |raw: Vec<u8>| {
            let wire = TOPIC
                .sign(&key(), GENESIS, ENDPOINT, CHALLENGE, SEQUENCE, raw)
                .unwrap();
            assert_eq!(receive(&wire), Err(Error::InvalidListing));
        };
        let valid = tree().pack().unwrap();
        let mut truncated = valid.clone();
        truncated.pop();
        reject(truncated);
        let mut trailing = valid.clone();
        trailing.push(0);
        reject(trailing);
        for bad_path in [b"a//", b"a/.", b"\xff/b"] {
            let mut bad = valid.clone();
            bad[11..14].copy_from_slice(bad_path);
            reject(bad);
        }
        let mut duplicate = valid.clone();
        duplicate[8] = 2;
        duplicate.extend(&valid[9..]);
        reject(duplicate);
        reject(vec![0xff, 0xff]);
    }

    #[test]
    fn unsafe_components_and_ambiguous_trees_are_not_signable() {
        let reject = |tree: &Listing| {
            assert!(send(Some(tree)).is_err());
            assert!(revision(tree).is_err());
        };
        for bad in [
            "",
            " ",
            ".",
            "..",
            ".hidden",
            "a:b",
            "a\\b",
            "a\nb",
            "a\u{202e}b",
            "a\u{2066}b",
            "a\u{2028}b",
            "a\u{2029}b",
            "a\u{200b}b",
            &"é".repeat(128),
        ] {
            reject(&Listing {
                name: bad.into(),
                ..tree()
            });
            reject(&Listing {
                entries: vec![entry(&format!("ok/{bad}/leaf"))],
                ..tree()
            });
        }
        for path in ["/root", "a//b", "trailing/", "a/../b", "a/.secret"] {
            reject(&Listing {
                entries: vec![entry(path)],
                ..tree()
            });
        }
        for paths in [["z", "b", "c"], ["a", "a", "b"], ["a", "a!", "a/b"]] {
            reject(&Listing {
                entries: paths.map(entry).into(),
                ..tree()
            });
        }
        let mut deep = tree();
        deep.name = "a".repeat(255);
        deep.entries[0].path = vec![deep.name.as_str(); 33].join("/");
        assert_eq!(
            receive(&send(Some(&deep)).unwrap()).unwrap().as_ref(),
            Some(&deep)
        );
        deep.entries[0].path.push_str("/a");
        reject(&deep);
        let mut huge = tree();
        for size in [(8 << 30) + 1, 128 << 40, FileObject::MAX_SIZE] {
            huge.entries[0].file.size = size;
            assert_eq!(
                receive(&send(Some(&huge)).unwrap()).unwrap().as_ref(),
                Some(&huge)
            );
        }
        huge.entries[0].file.size += 1;
        reject(&huge);
        huge.entries[0].file.size = FileObject::MAX_SIZE;
        huge.entries.push(entry("c"));
        huge.entries[1].file.size = FileObject::MAX_SIZE;
        reject(&huge);
    }

    #[test]
    fn the_largest_allowed_tree_fits_one_frame() {
        let mut listing = Listing {
            name: "x".repeat(255),
            entries: (0..4096)
                .map(|i| entry(&format!("{i:04}/{}", "x".repeat(251))))
                .collect(),
        };
        let wire = send(Some(&listing)).unwrap();
        assert!(wire.len() <= MAX_WIRE);
        assert_eq!(receive(&wire).unwrap().as_ref(), Some(&listing));
        listing.entries[0].path.push('x');
        assert_eq!(send(Some(&listing)), Err(Error::Limit));
        listing.entries[0].path = "0".into();
        listing.entries.push(entry("z"));
        assert_eq!(send(Some(&listing)), Err(Error::Limit));
    }
}
