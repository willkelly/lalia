use anyhow::{Result, ensure};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::sync::{Key, Set};

use crate::sync::{Chunk, Job, JobKind, Need, Position, Read};

impl Read<'_> {
    /// The next page of at most 1,000 jobs.
    pub fn jobs(&self, after: i64) -> Result<Vec<Job>> {
        self.job_page(after, 1_000)
    }

    pub fn neighbours(
        &self,
        a: AudienceId,
        set: Set,
        key: Key,
    ) -> Result<(Option<Chunk>, Option<Chunk>)> {
        ensure!(set.contains(key), "wrong comparison set");
        let dir = self.directory(a, set);
        Ok((dir.floor(&key.bytes())?, dir.next(&key.bytes())?))
    }
}

impl Position {
    /// Coverage in progress, with the last signer examined for this tuple.
    pub fn partial_share(&self) -> Result<Option<(Need, DeviceId)>> {
        if self.kind != JobKind::Share {
            return Ok(None);
        }
        Ok(self.share_cursor()?.and_then(|c| c.partial()))
    }
}
