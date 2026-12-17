//! General journal framing. Opening the local wrap alone does not
//! authenticate either the signed post or the optional sender deposit.
use super::{Binding, Id, Key, Sealed, Zeroizing, invalid, io};
use lalia_core::history::channel::{General, GeneralEvidence};

pub use crate::network_log::tag::{ARCHIVED, GENERAL_POST as POST, GENERAL_RECEIPT as RECEIPT};
pub const STREAM: &str = "network.general.stream";

pub struct Stored<'a> {
    pub received: i64,
    pub id: Id,
    pub packet: &'a [u8],
    pub archive: Option<&'a [u8]>,
}

/// Historical evidence only. No forwarding grant, current position or
/// visibility is implied. Only `Stored::verify` constructs this value.
pub struct VerifiedFrame {
    received: i64,
    object: Sealed,
    inner: Zeroizing<Vec<u8>>,
    post: GeneralEvidence,
    binding: Option<Binding>,
}

impl VerifiedFrame {
    pub fn received(&self) -> i64 {
        self.received
    }

    pub fn inner(&self) -> &[u8] {
        &self.inner
    }

    pub fn post(&self) -> &GeneralEvidence {
        &self.post
    }

    pub fn into_post(self) -> GeneralEvidence {
        self.post
    }

    pub fn binding(&self) -> Option<Binding> {
        self.binding
    }

    pub fn history_record(&self) -> io::Result<(&Id, Zeroizing<Vec<u8>>)> {
        self.object.history_record(&self.inner)
    }
}

impl Stored<'_> {
    pub fn open(&self, genesis: Id, key: &Key) -> io::Result<(Sealed, Zeroizing<Vec<u8>>)> {
        Sealed::open(genesis, self.id, key, self.packet, self.archive)
    }

    pub fn verify(&self, genesis: Id, key: &Key, channel: &General) -> io::Result<VerifiedFrame> {
        let (object, inner) = self.open(genesis, key)?;
        let post = channel.inspect(&inner).map_err(|_| invalid())?;
        if self.id != post.event {
            return Err(invalid());
        }
        let binding = object.verify(post.grant.device, post.grant.signing_key)?;
        Ok(VerifiedFrame {
            received: self.received,
            object,
            inner,
            post,
            binding,
        })
    }
}

pub fn stored(bytes: &[u8]) -> io::Result<Stored<'_>> {
    let [tag @ (POST | ARCHIVED), data @ ..] = bytes else {
        return Err(invalid());
    };
    let (time, rest) = data.split_first_chunk::<8>().ok_or_else(invalid)?;
    let (id, packet) = rest.split_first_chunk::<32>().ok_or_else(invalid)?;
    let (archive, packet) = if *tag == ARCHIVED {
        let (length, rest) = packet.split_first_chunk::<2>().ok_or_else(invalid)?;
        let (archive, packet) = rest
            .split_at_checked(usize::from(u16::from_be_bytes(*length)))
            .ok_or_else(invalid)?;
        (Some(archive), packet)
    } else {
        (None, packet)
    };
    Ok(Stored {
        received: i64::from_be_bytes(*time),
        id: *id,
        packet,
        archive,
    })
}

pub fn record(object: &Sealed, received: i64, key: &Key) -> io::Result<Vec<u8>> {
    let (packet, archive) = object.wrap(key)?;
    let mut record = vec![if archive.is_some() { ARCHIVED } else { POST }];
    record.extend(received.to_be_bytes());
    record.extend(object.event());
    if let Some(archive) = archive {
        record.extend(
            u16::try_from(archive.len())
                .map_err(|_| invalid())?
                .to_be_bytes(),
        );
        record.extend(archive);
    }
    record.extend(packet);
    Ok(record)
}
