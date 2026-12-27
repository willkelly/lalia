//! A store that cannot be trusted (`sync-3h.md`). Once one read or write has
//! found that, nothing more is committed and the files keep their bytes, also
//! if whoever asked does not pass the error on.
use crate::is_disk_full;
use rusqlite::ErrorCode;
use std::cell::Cell;

/// The person has to decide. What another device can send again without a
/// question never gets here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the messages or keys in the database are damaged")
    }
}

impl std::error::Error for Unreadable {}

pub(crate) fn failure(error: &anyhow::Error) -> Option<&rusqlite::Error> {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref())
        .find(|e| matches!(e, rusqlite::Error::SqliteFailure(..)))
}

fn damaged(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

/// Why SQLite cannot run SQL on the tables that are there. It names a place in
/// the SQL for some reasons, and rusqlite has another kind for those.
pub(crate) fn does_not_fit(error: &rusqlite::Error) -> Option<String> {
    let (code, why) = if let rusqlite::Error::SqlInputError { error, msg, .. } = error {
        (error, msg.clone())
    } else {
        (error.sqlite_error()?, error.to_string())
    };
    (code.extended_code.get() == rusqlite::ffi::SQLITE_ERROR).then_some(why)
}

impl Unreadable {
    /// A read that SQLite could not make, such as from a disk that is away,
    /// says nothing about the store. So its own report goes first. A full disk
    /// says nothing either, whoever reports it.
    #[must_use]
    pub fn is_in(error: &anyhow::Error) -> bool {
        // It can also stand behind an error of a read by rows.
        let said = || error.is::<Self>() || error.chain().any(|cause| cause.is::<Self>());
        !is_disk_full(&**error) && failure(error).map_or_else(said, damaged)
    }

    /// What the first look at a store found. Its statements never change and
    /// ask only for what every form has, so one that SQLite cannot even
    /// prepare ("no such table") has found damage as well. The same goes for the
    /// fixed steps from one form to the next.
    pub(crate) fn at_first_look(error: anyhow::Error) -> anyhow::Error {
        if is_disk_full(&*error) {
            return error;
        }
        match failure(&error) {
            Some(e) if does_not_fit(e).is_some() => {
                anyhow::Error::new(Self).context(format!("{error:#}"))
            }
            Some(_) => error,
            None => error.context(Self),
        }
    }
}

/// Whether a connection has met damage.
#[derive(Default)]
pub(crate) struct Health(Cell<bool>);

impl Health {
    pub(crate) fn is_bad(&self) -> bool {
        self.0.get()
    }

    /// What SQLite answered. It goes on unchanged.
    pub(crate) fn note<T>(&self, answer: rusqlite::Result<T>) -> rusqlite::Result<T> {
        if answer.as_ref().is_err_and(damaged) {
            self.0.set(true);
        }
        answer
    }

    pub(crate) fn unreadable(&self) -> Unreadable {
        self.0.set(true);
        Unreadable
    }

    /// Something that every commit saves whole does not fit together.
    ///
    /// The person is then asked to give the store up. So nothing may come here
    /// that an earlier version could have written: whoever checks more
    /// strictly than the versions before has to take what they saved, or
    /// repair it. `upgrade.rs` opens a store of each of them.
    pub(crate) fn distrust(&self, error: anyhow::Error) -> anyhow::Error {
        if is_disk_full(&*error) {
            return error;
        }
        match failure(&error) {
            Some(failure) if !damaged(failure) => error,
            Some(_) | None => error.context(self.unreadable()),
        }
    }

    /// Say at the end of an opening why it failed.
    pub(crate) fn judge(&self, error: anyhow::Error) -> anyhow::Error {
        if error.is::<Unreadable>() && Unreadable::is_in(&error) {
            self.unreadable();
            return error;
        }
        if self.is_bad() || Unreadable::is_in(&error) {
            return anyhow::Error::new(self.unreadable()).context(format!("{error:#}"));
        }
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_damage_is_damage() {
        let failed = |code| {
            let code = rusqlite::ffi::Error::new(code);
            anyhow::Error::new(rusqlite::Error::SqliteFailure(code, None)).context("reading")
        };
        for (code, bad, first) in [
            (rusqlite::ffi::SQLITE_CORRUPT, true, true),
            (rusqlite::ffi::SQLITE_NOTADB, true, true),
            (rusqlite::ffi::SQLITE_FULL, false, false),
            // Also a full disk (`is_disk_full`).
            (rusqlite::ffi::SQLITE_IOERR_SHMSIZE, false, false),
            (rusqlite::ffi::SQLITE_IOERR, false, false),
            (rusqlite::ffi::SQLITE_IOERR_READ, false, false),
            (rusqlite::ffi::SQLITE_CANTOPEN, false, false),
            (rusqlite::ffi::SQLITE_BUSY, false, false),
            (rusqlite::ffi::SQLITE_LOCKED, false, false),
            (rusqlite::ffi::SQLITE_READONLY, false, false),
            (rusqlite::ffi::SQLITE_NOMEM, false, false),
            // Damage only for texts that fit every whole store.
            (rusqlite::ffi::SQLITE_ERROR, false, true),
        ] {
            assert_eq!(Unreadable::is_in(&failed(code)), bad, "{code}");
            let looked = Unreadable::at_first_look(failed(code));
            assert_eq!(Unreadable::is_in(&looked), first, "{code}");
            // Also where something would otherwise not fit together.
            let health = Health::default();
            let error = health.distrust(failed(code));
            assert_eq!((health.is_bad(), Unreadable::is_in(&error)), (bad, bad));
            assert_eq!(Unreadable::is_in(&health.judge(failed(code))), bad);
        }
        assert!(Unreadable::is_in(
            &Health::default().distrust(anyhow::anyhow!("odd"))
        ));
        assert!(!Unreadable::is_in(&anyhow::anyhow!("odd")));
        // A full disk that SQLite did not report.
        let full = || anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert!(!Unreadable::is_in(&Unreadable::at_first_look(full())));
        let health = Health::default();
        assert!(!Unreadable::is_in(&health.distrust(full())));
        assert!(!Unreadable::is_in(&health.judge(full())) && !health.is_bad());
        // A read by rows has only the errors of SQLite.
        for (cause, bad) in [
            (anyhow::Error::new(Unreadable), true),
            (anyhow::anyhow!("odd"), false),
        ] {
            let error = anyhow::Error::new(crate::original::failed(cause));
            assert_eq!(Unreadable::is_in(&error), bad);
        }
    }
}
