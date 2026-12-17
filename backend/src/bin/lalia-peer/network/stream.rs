//! The signing key and its last signed position belong together. Restoring
//! a shorter message journal must not reset an existing writer's sequence.
//! Keep a signed header, never a second copy of the short-lived text.
use super::{Directory, EndpointId, History, Id, SigningKey, Wire, invalid, saved, stage};
use crate::publish;
use lalia::network_log::safe::{POST, STREAM as FILE};
use lalia_core::history::channel::Admission;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct Stream {
    path: PathBuf,
    device: Id,
    position: (u64, Id),
}

impl Stream {
    pub(super) fn create(dir: &Path, key: &SigningKey) -> io::Result<()> {
        let path = dir.join(FILE);
        publish(&path, stage(&path, key.verifying_key().as_bytes())?)
    }

    pub(super) fn restore(
        dir: &Path,
        directory: &Directory,
        local: EndpointId,
        history: &mut History,
    ) -> io::Result<Self> {
        let grant = directory
            .local_grant(local)
            .ok_or_else(|| invalid("inactive writer"))?;
        let path = dir.join(FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let empty = bytes.as_deref() == Some(grant.signing_key.as_slice());
        let mut writer = Self {
            path,
            device: grant.device,
            position: (0, [0; 32]),
        };
        // A verified checkpoint may put us ahead of the journal if a
        // crash interrupted append. Never fall back past a write error.
        if !empty
            && let Some(bytes) = &bytes
            && let Err(error) = writer.restore_header(bytes, directory, history)
            && error.kind() != io::ErrorKind::InvalidData
        {
            return Err(error);
        }
        writer.reconcile(&history.channel)?;
        if !empty && writer.position.0 == 0 {
            // A missing checkpoint is never proof that this key is new.
            return Err(invalid("no verified signing position"));
        }
        Ok(writer)
    }

    /// Sequence numbers are the non-reuse boundary. The event ID only
    /// breaks ties *among usable siblings*. A late predecessor can disprove
    /// a previously selected sibling without making the sequence unusable.
    pub(super) fn reconcile(&mut self, channel: &super::Channel) -> io::Result<()> {
        let anchor = channel.signing_anchor(self.device).map_err(invalid)?;
        if anchor.as_ref().map_or(0, |a| a.sequence) < self.position.0 {
            return Err(invalid("missing writer position"));
        }
        if let Some(anchor) = anchor {
            let position = (anchor.sequence, anchor.id);
            if position != self.position {
                self.advance(position, anchor.received_ms, &anchor.wire)?;
            }
        }
        Ok(())
    }

    fn restore_header(
        &mut self,
        bytes: &[u8],
        directory: &Directory,
        history: &mut History,
    ) -> io::Result<()> {
        let [POST, data @ ..] = bytes else {
            return Err(invalid("invalid signing checkpoint"));
        };
        let (time, frame) = data
            .split_first_chunk::<8>()
            .ok_or_else(|| invalid("short checkpoint"))?;
        let wire = Wire::wrap(frame).ok_or_else(|| invalid("invalid checkpoint"))?;
        let post = history
            .channel
            .stage_roster(&directory.roster, &wire, i64::from_be_bytes(*time), false)
            .map_err(invalid)?
            .filter(|post| post.device() == self.device)
            .ok_or_else(|| invalid("wrong checkpoint writer"))?;
        if post.anchor().map_err(invalid)?.bytes().map_err(invalid)? != frame {
            return Err(invalid("checkpoint is not a signed header"));
        }
        self.position = (post.sequence(), post.id());
        if post.fresh() {
            // Recovery may have only the signing key and checkpoint. Use
            // its actual predecessor for offline continuation. Normal sync
            // requests the missing body by ID until its original deadline.
            history.log.writer()?.append(bytes)?;
            history.feed.publish(post.id());
            post.install();
        } else if !post.held() {
            return Err(invalid("missing writer position"));
        } else if post.received_ms() != i64::from_be_bytes(*time) {
            // Use the journal's original receipt after restoring the two
            // files from different points in the device's history.
            self.advance(
                self.position,
                post.received_ms(),
                &post.anchor().map_err(invalid)?,
            )?;
        }
        Ok(())
    }

    pub(super) fn check(&self, channel: &super::Channel) -> io::Result<()> {
        let position = channel
            .signing_anchor(self.device)
            .map_err(invalid)?
            .map_or((0, [0; 32]), |anchor| (anchor.sequence, anchor.id));
        if position != self.position {
            return Err(invalid("the signing position has changed"));
        }
        Ok(())
    }

    pub(super) fn observe(&mut self, post: &Admission<'_>) -> io::Result<()> {
        let position = (post.sequence(), post.id());
        if post.device() != self.device || position <= self.position {
            return Ok(());
        }
        self.advance(
            position,
            post.received_ms(),
            &post.anchor().map_err(invalid)?,
        )
    }

    fn advance(&mut self, position: (u64, Id), received: i64, wire: &Wire) -> io::Result<()> {
        let bytes = saved(received, wire)?;
        stage(&self.path, &bytes)?.persist(&self.path)?;
        #[cfg(unix)]
        fs::File::open(crate::parent_dir(&self.path))?.sync_all()?;
        self.position = position;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_core::{
        Envelope, SAFE_CHAT,
        history::{PostGrant, channel::Channel},
    };

    #[cfg(target_os = "linux")]
    #[test]
    fn migration_checks_the_peer_checkpoint_without_repairing_it() -> crate::network::Result<()> {
        use crate::network::{Journal, Writer, configure_fixture, existing_identity, paused, seal};
        use lalia::network_log::{
            ProfileLock,
            database::{Candidate, Scope},
        };
        use std::{os::unix::fs::PermissionsExt, sync::Arc};

        let source = tempfile::tempdir()?;
        let path = source.path();
        configure_fixture(path, &["create".into(), "127.0.0.1:4567".into()])?;
        let local = existing_identity(path)?.public();
        let (directory, key) = Directory::load(path, local)?;
        let mut peer = paused::session(path, Arc::new(directory.clone()))?;
        let stream = path.join(FILE);
        let marker = fs::read(&stream)?;
        peer.apply(
            serde_json::json!({"op":"submit","chat":SAFE_CHAT,"id":"safe","text":"synthetic"}),
        )?;
        let checkpoint = fs::read(&stream)?;
        assert_ne!(checkpoint, marker);
        let before = paused::snapshot(path)?;
        let history = History::inspect(&directory, peer.history.log, local)?;
        assert!(before == paused::snapshot(path)?);
        let Journal::Open(log, Writer::Live) = &history.log else {
            panic!("expected committed history");
        };
        let log = log.journal()?;
        let roster = &directory.roster;
        let archive = seal::Key::load(path)?;
        let scope = Scope::member(roster, *local.as_bytes(), &key)?;
        for (bytes, expected) in [(&checkpoint, true), (&marker, false)] {
            fs::write(&stream, bytes)?;
            let before = paused::snapshot(path)?;
            let staging = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()?;
            let lock = || ProfileLock::acquire(staging.path());
            let id = Candidate::create(lock()?, &scope)?;
            let mut db = Candidate::open(lock()?, &scope, id)?;
            db.stage_controls(roster)?;
            db.stage_general(log, roster, &archive)?;
            db.close()?;
            let db = Candidate::open(lock()?, &scope, id)?;
            assert_eq!(
                db.verify_safe_floor(log, roster, &archive, &history.channel)
                    .is_ok(),
                expected
            );
            assert_eq!(fs::read(&stream)?, *bytes);
            assert!(before == paused::snapshot(path)?);
        }
        Ok(())
    }

    #[test]
    fn a_smaller_usable_sibling_replaces_the_checkpoint_but_a_shorter_stream_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes(&[1; 32]);
        let grant = PostGrant {
            signing_key: key.verifying_key().to_bytes(),
            account: [2; 32],
            membership: [3; 32],
            device: [4; 32],
        };
        let mut writer = Stream {
            path: dir.path().join(FILE),
            device: grant.device,
            position: (0, [0; 32]),
        };
        let mut channel = Channel::new([5; 32], [6; 32], vec![grant.clone()]).unwrap();
        let compose = |channel: &Channel, id: &str| {
            channel
                .compose(
                    &grant,
                    &key,
                    &Envelope {
                        chat: SAFE_CHAT.into(),
                        id: id.into(),
                        text: id.into(),
                        ts: Some(1),
                        reply: None,
                        extensions: Default::default(),
                    },
                )
                .unwrap()
        };
        let mut siblings = [compose(&channel, "first"), compose(&channel, "other")].map(|wire| {
            let post = channel.stage(wire, 1, |_, _, _| true).unwrap();
            let id = post.id();
            writer.observe(&post).unwrap();
            post.install();
            id
        });
        siblings.sort();
        assert_eq!(writer.position, (1, siblings[1]));
        channel
            .reauthorize(vec![grant.clone()], |_, id, _| *id != siblings[1])
            .unwrap();
        writer.reconcile(&channel).unwrap();
        assert_eq!(writer.position, (1, siblings[0]));
        assert_eq!(
            fs::read(&writer.path).unwrap(),
            saved(1, &channel.header(&siblings[0]).unwrap()).unwrap()
        );
        let next = compose(&channel, "continued");
        let post = channel.stage(next, 2, |_, _, _| true).unwrap();
        assert_eq!(post.sequence(), 2);
        writer.observe(&post).unwrap();
        let checkpoint = fs::read(&writer.path).unwrap();
        drop(post);
        assert!(writer.reconcile(&channel).is_err());
        assert_eq!(fs::read(&writer.path).unwrap(), checkpoint);
    }
}
