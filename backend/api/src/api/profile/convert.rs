//! The one-time conversion of a profile to today's form, for the two that have
//! an older one (long-history.md, 7). No app contains it.
use super::*;
use lalia_node::flush;
use lalia_node::sync::profile::convert;
use std::os::unix::fs::MetadataExt;

const NEW: &str = "lalia.new";
/// Here the old store stays. Only the person deletes it.
const KEPT: &str = "before-conversion";

/// Every step can be the last, and the next run goes on. `step` hears what
/// comes next, and can end it there.
#[frb(ignore)]
pub fn convert_profile(
    dir: &Path,
    step: &mut dyn FnMut(&'static str) -> Result<(), String>,
) -> Result<String, ApiError> {
    let mut step = |text| step(text).map_err(ApiError::from);
    let (db, new) = (dir.join(DATABASE), dir.join(NEW));
    let kept = dir.join(KEPT).join(DATABASE);
    // The last run ended between the last two steps. No program opens a
    // database with two names.
    if exists(&kept)? && exists(&db)? && node(&kept)? == node(&db)? {
        std::fs::remove_file(&kept).map_err(io)?;
    }
    let writer = Writer::acquire(&db).map_err(|e| {
        if e.is::<StoreInUse>() {
            ApiError::ProfileInUse
        } else {
            io(e)
        }
    })?;
    let file = File::open(dir.join("identity.cbor")).map_err(unreadable)?;
    let mut id = Identity::read(&file, Opening::App)?;
    if writer.lost().map_err(io)?.is_some() || !exists(&db)? {
        return Err(ApiError::DatabaseLost);
    }
    let binding = id.binding.ok_or(ApiError::ProfileNotJoined)?;
    let old = db.metadata().map_err(io)?.len();
    if old == 0 {
        return Err(ApiError::DatabaseLost);
    }

    step("Close the old store.")?;
    convert::close(&writer).map_err(io)?;
    let form = convert::form(&db).map_err(io)?;
    let done = format!(
        "The old store is {}, with {} bytes. Lalia never deletes it.",
        kept.display(),
        old
    );
    let lock = dir.join(format!("{NEW}.writer"));
    let tidy = || match std::fs::remove_file(&lock) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(e)),
        _ => Ok(()),
    };
    match (id.form >= Some(FIRST_FORM), form >= FIRST_FORM) {
        (true, true) => {
            tidy()?;
            return Ok(format!("This profile is converted already. {done}"));
        }
        (false, true) => return Err(ApiError::InvalidIdentity),
        (true, false) if !exists(&new)? => {
            return Err(ApiError::IncompatibleStore(
                "somebody has put the old store back after the conversion; others may have \
                 messages that it lacks, so it is not converted again"
                    .into(),
            ));
        }
        // The new store was complete before the number was saved.
        (true, false) if convert::complete(&db, &new).map_err(io)? => {}
        // Also if the new one is there and is not whole. The old one is.
        (_, false) => {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let left = dir.join(format!("{NEW}{suffix}"));
                if exists(&left)? {
                    std::fs::remove_file(left).map_err(io)?;
                }
            }
            if exists(&kept)? {
                return Err(ApiError::Other(format!(
                    "there is an older store in {}; move it away first",
                    kept.display()
                )));
            }
            let disk = rustix::fs::statvfs(dir).map_err(io)?;
            let free = disk.f_bavail.saturating_mul(disk.f_frsize);
            // Too much, but how large the new one gets is known only afterwards.
            if free < old {
                return Err(ApiError::Other(format!(
                    "the conversion needs {old} bytes of free space, and only {free} are free; nothing was changed"
                )));
            }
            let mut step = |text| step(text).map_err(Into::into);
            id.member(binding)
                .convert(&db, &new, &mut step)
                .map_err(|e| ApiError::Other(format!("{e:#}")))?;
            flush(dir).map_err(io)?;
            step("Close the profile for older versions.").map_err(io)?;
            id.form = Some(STORE_FORM);
            id.save(dir, true)?;
        }
    }
    step("Give the old store its second name.")?;
    create_private_dir(&dir.join(KEPT))?;
    std::fs::hard_link(&db, &kept).map_err(io)?;
    flush(&dir.join(KEPT)).map_err(io)?;
    flush(dir).map_err(io)?;
    step("Put the new store in its place.")?;
    std::fs::rename(&new, &db).map_err(io)?;
    flush(dir).map_err(io)?;
    step("Remove what the conversion needed.")?;
    tidy()?;
    Ok(format!("Converted. {done}"))
}

fn node(path: &Path) -> Result<(u64, u64), ApiError> {
    let meta = path.metadata().map_err(io)?;
    Ok((meta.dev(), meta.ino()))
}
