//! Independent full legacy replay for migration tests and measurement.
//! Borrow only exact packets already held by the locked legacy reader.
use super::*;
use crate::network::{Journal, Writer};
use lalia::{network_discord::units, network_log::Frame, network_seal::frame::VerifiedFrame};

#[cfg(test)]
#[path = "import/tests.rs"]
mod tests;

/// General's contribution to a whole-frame reduction. Other families
/// still need their own verification before the input can be accepted.
fn inspect(
    frame: Frame<'_>,
    genesis: Id,
    archive: &Key,
    room: &General,
) -> io::Result<(usize, Option<VerifiedFrame>)> {
    let mut observations = 1;
    let evidence = match frame {
        Frame::Packet(bytes @ [POST | ARCHIVED, ..]) => {
            let verified = stored(bytes)?.verify(genesis, archive, room)?;
            if let Some(payload) = &verified.post().discord {
                observations = units(genesis, payload)?;
            }
            Some(verified)
        }
        Frame::Packet([RECEIPT, id @ ..]) => {
            let _: Id = id.try_into().map_err(invalid)?;
            None
        }
        _ => None,
    };
    Ok((observations, evidence))
}

pub(super) struct Import<'a> {
    room: General,
    genesis: Id,
    archive: &'a Key,
    carriers: BTreeMap<u64, (Id, &'a [u8])>,
}

impl<'a> Import<'a> {
    /// Stage every original input, even an unselected or duplicate post.
    /// The caller must discard staging on failure. The extension vector
    /// supplies storage, never order, framing, or authority.
    pub(super) fn walk(
        directory: &Directory,
        history: &'a History,
        archive: &'a Key,
        mut stage: impl FnMut(u64, Frame<'_>, usize, Option<&VerifiedFrame>) -> io::Result<()>,
    ) -> io::Result<Self> {
        let Journal::Open(log, Writer::Live) = &history.log else {
            return Err(invalid("unavailable import source"));
        };
        let mut room = General::open(&directory.roster).map_err(invalid)?;
        let genesis = directory.genesis();
        let mut carriers = BTreeMap::new();
        let mut records = history
            .extensions
            .iter()
            .map(Vec::as_slice)
            .filter(|bytes| matches!(*bytes, [POST | ARCHIVED | RECEIPT, ..]));
        log.journal()?.import_prefix(
            *history.local.as_bytes(),
            directory.roster.controls(),
            |ordinal, frame| {
                let original = match frame {
                    Frame::Packet(bytes @ [POST | ARCHIVED | RECEIPT, ..]) => Some(
                        records
                            .next()
                            .filter(|&record| record == bytes)
                            .ok_or_else(|| invalid("General replay differs from journal"))?,
                    ),
                    _ => None,
                };
                let (input, evidence) = inspect(frame, genesis, archive, &room)?;
                if let Some(verified) = &evidence {
                    // Replay signing slots from this prefix only. Forwarding
                    // grants and the live writer checkpoint are separate.
                    let post = room
                        .restore(verified.inner(), verified.received())
                        .map_err(invalid)?;
                    if post.fresh() {
                        post.install();
                    }
                    if verified.post().discord.is_some() {
                        let bytes = original.ok_or_else(|| invalid("missing carrier frame"))?;
                        carriers.insert(ordinal, (verified.post().event, bytes));
                    }
                }
                stage(ordinal, frame, input, evidence.as_ref())
            },
        )?;
        if records.next().is_some() {
            return Err(invalid("extra General replay record"));
        }
        room.recheck(&directory.roster).map_err(invalid)?;
        let mut needed: BTreeSet<_> = room
            .discord_positions(&directory.roster)
            .map_err(invalid)?
            .into_iter()
            .collect();
        // Keep the first verified body in append order. Neither a header
        // witness nor a later archive upgrade can reserve its ordinal.
        carriers.retain(|_, (event, _)| needed.remove(event));
        if !needed.is_empty() {
            return Err(invalid("missing carrier"));
        }
        Ok(Self {
            room,
            genesis,
            archive,
            carriers,
        })
    }

    pub(super) fn positions(&self) -> impl Iterator<Item = (u64, Id)> + '_ {
        self.carriers.iter().map(|(&n, &(id, _))| (n, id))
    }

    pub(super) fn load(&self, ordinal: u64, event: Id) -> io::Result<Zeroizing<Vec<u8>>> {
        let (_, bytes) = self
            .carriers
            .get(&ordinal)
            .filter(|(id, _)| *id == event)
            .ok_or_else(|| invalid("missing carrier"))?;
        let post = stored(bytes)?
            .verify(self.genesis, self.archive, &self.room)?
            .into_post();
        if post.event != event {
            return Err(invalid("wrong carrier"));
        }
        post.discord.ok_or_else(|| invalid("missing carrier body"))
    }
}
