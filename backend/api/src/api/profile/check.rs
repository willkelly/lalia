//! Says whether this version opens a profile, before the person updates.
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicBool;

/// No profile has such a name, so a start never takes one for a profile.
const COPY: &str = ".lalia-check-";

/// The copies in `place` that a killed check could not remove.
#[frb(ignore)]
pub fn left_checks(place: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut left = Vec::new();
    for entry in std::fs::read_dir(place)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(COPY) {
            left.push(entry.path());
        }
    }
    Ok(left)
}

/// Does with a copy what a start of the app does, and then opens everything
/// in it. A copy, because opening writes: SQLite works through the WAL, and a
/// version can raise the form. It is private, lies in `place`, reaches nobody
/// and is gone at every end, also after `stop`. The profile is only read, and
/// stays locked meanwhile. What is said holds counts and reasons only.
#[frb(ignore)]
pub fn check_profile(dir: &Path, place: &Path, stop: &AtomicBool) -> Result<String, String> {
    check(dir, place, stop).map_err(|error| match error {
        ApiError::IncompatibleStore(why) | ApiError::Other(why) => without_ids(&why),
        error => error.to_string(),
    })
}

fn check(dir: &Path, place: &Path, stop: &AtomicBool) -> Result<String, ApiError> {
    let db = dir.join(DATABASE);
    let lock = || {
        Writer::acquire(&db).map_err(|e| {
            if e.is::<StoreInUse>() {
                ApiError::ProfileInUse
            } else {
                io(e)
            }
        })
    };
    if !exists(&dir.join(IDENTITY))? {
        // As a start says it: whoever has a store, or lost one, is not new.
        let mut had = exists(&db)?;
        for suffix in REMAINS {
            had |= exists(&dir.join(format!("{DATABASE}{suffix}")))?;
        }
        // Only a folder that Lalia has opened before gets its lock file here.
        if !had && exists(&dir.join(format!("{DATABASE}.writer")))? {
            had = lock()?.lost().map_err(io)?.is_some();
        }
        return Err(if had {
            ApiError::InvalidIdentity
        } else {
            ApiError::ProfileNotJoined
        });
    }
    if !exists(&db)? {
        return Err(ApiError::DatabaseLost);
    }
    let writer = lock()?;
    if writer.lost().map_err(io)?.is_some() {
        return Err(ApiError::DatabaseLost);
    }
    let mut files = Vec::new();
    let mut size = 0;
    for name in [
        "identity.cbor",
        DATABASE,
        "lalia.sqlite3-wal",
        "lalia.sqlite3-journal",
    ] {
        let path = dir.join(name);
        if exists(&path)? {
            size += path.metadata().map_err(io)?.len();
            files.push(name);
        }
    }
    // A new form can need as much again.
    let need = size.saturating_mul(2);
    let disk = rustix::fs::statvfs(place).map_err(io)?;
    let free = disk.f_bavail.saturating_mul(disk.f_frsize);
    if free < need {
        return Err(io(format!(
            "the check needs {need} bytes of free space for its copy, and only {free} are free"
        )));
    }
    let copy = tempfile::Builder::new()
        .prefix(COPY)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(place)
        .map_err(io)?;
    let found = (files.iter())
        .try_for_each(|name| copied(&dir.join(name), &copy.path().join(name), stop))
        .and_then(|()| opened(copy.path(), stop));
    let folder = copy.path().display().to_string();
    copy.close().map_err(|e| {
        io(format!(
            "delete {folder} yourself, it holds your messages: {e}"
        ))
    })?;
    found
}

fn go_on(stop: &AtomicBool) -> Result<(), ApiError> {
    if stop.load(Ordering::Relaxed) {
        return Err(io("stopped, nothing is known"));
    }
    Ok(())
}

fn copied(from: &Path, to: &Path, stop: &AtomicBool) -> Result<(), ApiError> {
    let from = File::open(from).map_err(unreadable)?;
    let mut to = File::create_new(to).map_err(io)?;
    loop {
        go_on(stop)?;
        if std::io::copy(&mut (&from).take(1 << 26), &mut to).map_err(io)? == 0 {
            return Ok(());
        }
    }
}

fn opened(copy: &Path, stop: &AtomicBool) -> Result<String, ApiError> {
    let profile = Profile::inspect(copy.to_owned())?;
    // The start below says "damaged" to this. Here the person has to hear that
    // the messages can be whole. What else is wrong is said there.
    let steps = lalia_node::unfit_steps(&copy.join(DATABASE));
    if let Ok((form, unfit)) = &steps
        && !unfit.is_empty()
    {
        let steps = unfit.iter().map(|(to, why)| format!("{to}: {why}"));
        return Err(io(format!(
            "the database says it has form {form}, but the steps to later forms do not fit it. \
             Lalia would call it damaged, though its messages can be whole. Steps to form {}",
            steps.collect::<Vec<_>>().join("; ")
        )));
    }
    let after = if profile.is_founder() {
        "If its database is ever damaged, you can only sign in to a new profile."
    } else {
        "If its database is ever damaged, you can go on with a new one and sign in again."
    };
    let session = profile.reopen_alone()?;
    let found = get_session(session.session_id)?
        .node
        .check(&|| !stop.load(Ordering::Relaxed));
    let closed = close_session(session.session_id);
    let found = found.map_err(|e| io(format!("{e:#}")))?;
    go_on(stop)?;
    closed?;
    let read = match found.closed {
        0 => "all".to_owned(),
        closed => format!("{} of", found.messages - closed),
    };
    let mut said = format!(
        "good: this version of Lalia opens the profile and can read {read} {} messages and changes in it.",
        found.messages
    );
    if found.damaged > 0 {
        said += &format!(
            "\n{} of {} saved records are damaged. Lalia asks other devices for them again.",
            found.damaged, found.records
        );
    }
    let (form, _) = steps.map_err(|e| io(format!("{e:#}")))?;
    said += &format!("\nIts database has form {form}, and all steps to form {STORE_FORM} fit it.");
    Ok(format!("{said}\n{after}"))
}

fn without_ids(text: &str) -> String {
    let word = |word: &str| {
        let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if bare.len() >= 12 && bare.bytes().all(|b| b.is_ascii_hexdigit()) {
            word.replace(bare, "(id)")
        } else {
            word.to_owned()
        }
    };
    text.split(' ').map(word).collect::<Vec<_>>().join(" ")
}
