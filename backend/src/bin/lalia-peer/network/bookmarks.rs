//! Replaceable local restart hints. No journal records, signatures or
//! network receipts. Keep reading the previous signed snapshots.
use super::*;
use history::{Bookmark, ChannelDisplays};
use serde::{Serialize, de::DeserializeOwned};

const SAFE: &str = "network.display";
const NATIVE: &str = "network.channels.display";
const TAG: &[u8] = b"lalia/local-bookmark\0";

fn local_key(key: &SigningKey) -> zeroize::Zeroizing<Id> {
    zeroize::Zeroizing::new(blake3::derive_key(
        "lalia local bookmark v1",
        key.as_bytes(),
    ))
}

fn checksum(key: &Id, genesis: Id, name: &str, payload: &[u8]) -> blake3::Hash {
    blake3::Hasher::new_keyed(key)
        .update(TAG)
        .update(&genesis)
        .update(name.as_bytes())
        .update(&[0])
        .update(payload)
        .finalize()
}

fn checked<'a>(data: &'a [u8], key: &SigningKey, genesis: Id, name: &str) -> Result<&'a [u8]> {
    let (payload, digest) = data.split_last_chunk::<32>().ok_or("short bookmark")?;
    // Read the original compact files too. Only write with the derived key.
    if checksum(&local_key(key), genesis, name, payload) != *digest
        && checksum(key.as_bytes(), genesis, name, payload) != *digest
    {
        return Err("incorrect bookmark checksum".into());
    }
    Ok(payload)
}

fn load<T: DeserializeOwned>(
    dir: &Path,
    key: &SigningKey,
    genesis: Id,
    name: &str,
    restore: impl FnOnce(std::result::Result<T, &[u8]>) -> Result<()>,
) -> Result<()> {
    let bytes = match fs::read(dir.join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    let Some(data) = bytes.strip_prefix(TAG) else {
        return restore(Err(&bytes));
    };
    let (mark, _) = postcard::take_from_bytes(checked(data, key, genesis, name)?)?;
    restore(Ok(mark))
}

fn replace<T: Serialize + DeserializeOwned>(
    dir: &Path,
    key: &SigningKey,
    genesis: Id,
    name: &str,
    mark: &T,
) -> Result<()> {
    let path = dir.join(name);
    let previous = match fs::read(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        result => result?,
    };
    let mut payload = postcard::to_stdvec(mark)?;
    // Preserve authenticated trailing fields even if the known prefix
    // changes size. A valid but unreadable prefix must not be overwritten.
    if let Some(data) = previous.strip_prefix(TAG)
        && let Ok(saved) = checked(data, key, genesis, name)
    {
        let (_, rest) = postcard::take_from_bytes::<T>(saved)?;
        payload.extend_from_slice(rest);
    }
    let digest = checksum(&local_key(key), genesis, name, &payload);
    let bytes = [TAG, &payload, digest.as_bytes()].concat();
    if previous != bytes {
        stage(&path, &bytes)?.persist(&path)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

impl Session<'_> {
    pub(super) fn restore_bookmarks(&mut self) {
        let genesis = self.directory.genesis();
        let key = &self.key;
        let safe = &mut self.history.channel;
        if load::<Bookmark>(self.dir, key, genesis, SAFE, |data| {
            match data {
                Ok(mark) => safe.restore_bookmark(mark),
                Err(old) => safe.restore_display(key, old),
            }
            .map_err(invalid)?;
            Ok(())
        })
        .is_err()
        {
            self.warning = Some(
                "Could not restore which messages you saw. Some late arrivals may be unmarked.",
            );
        }
        let Some(chat) = &mut self.general else {
            return;
        };
        if load::<Bookmark>(self.dir, key, genesis, general::DISPLAY, |data| {
            match data {
                Ok(mark) => chat.channel.restore_bookmark(mark),
                Err(old) => chat.channel.restore_display(key, old),
            }
            .map_err(invalid)?;
            Ok(())
        })
        .is_err()
        {
            self.warning = Some("Could not restore which messages you saw in General.");
        }
        if load(self.dir, key, genesis, NATIVE, |data| {
            chat.channel_displays = match data {
                Ok(marks) => ChannelDisplays::from_bookmarks(chat.channel.history(), marks),
                Err(old) => ChannelDisplays::restore(genesis, key, old),
            }
            .map_err(invalid)?;
            Ok(())
        })
        .is_err()
        {
            self.warning = Some("Could not restore which messages you saw in public channels.");
        }
    }

    pub(super) fn checkpoint_bookmarks(&self) -> Result<()> {
        if self.history.log.failure().is_some() {
            return Ok(());
        }
        let genesis = self.directory.genesis();
        if let Some(mark) = self.history.channel.bookmark() {
            replace(self.dir, &self.key, genesis, SAFE, &mark)?;
        }
        if let Some(chat) = &self.general {
            let history = chat.channel.history();
            if let Some(mark) = history.bookmark() {
                replace(self.dir, &self.key, genesis, general::DISPLAY, &mark)?;
            }
            let marks = chat.channel_displays.bookmarks();
            if !marks.is_empty() {
                replace(self.dir, &self.key, genesis, NATIVE, &marks)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_bookmarks_migrate_without_losing_extensions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let key = SigningKey::from_bytes(&[3; 32]);
        let genesis = [4; 32];
        let path = dir.join(SAFE);
        let extension = [0xff_u8, 0x00, 0x80];
        let old = (1_u64, [5_u8; 32]);
        let payload = postcard::to_stdvec(&(old, extension))?;
        let digest = checksum(key.as_bytes(), genesis, SAFE, &payload);
        fs::write(&path, [TAG, &payload, digest.as_bytes()].concat())?;
        load::<Bookmark>(dir, &key, genesis, SAFE, |data| {
            assert_eq!(
                postcard::to_stdvec(&data.unwrap())?,
                postcard::to_stdvec(&old)?
            );
            Ok(())
        })?;
        let next = (512_u64, [6_u8; 32]);
        replace(dir, &key, genesis, SAFE, &next)?;
        let bytes = fs::read(path)?;
        let data = bytes.strip_prefix(TAG).unwrap();
        let saved = checked(data, &key, genesis, SAFE)?;
        assert_eq!(saved, postcard::to_stdvec(&(next, extension))?);
        assert_ne!(
            &data[saved.len()..],
            checksum(key.as_bytes(), genesis, SAFE, saved).as_bytes()
        );
        assert!(checked(data, &key, genesis, NATIVE).is_err());
        assert!(checked(data, &key, [7; 32], SAFE).is_err());
        assert!(checked(data, &SigningKey::from_bytes(&[8; 32]), genesis, SAFE).is_err());
        let mut damaged = data.to_vec();
        damaged[saved.len() - 1] ^= 1;
        assert!(checked(&damaged, &key, genesis, SAFE).is_err());
        Ok(())
    }
}
