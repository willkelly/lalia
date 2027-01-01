//! Keep the same real path for Windows Firewall. Moving is optional: every
//! version can run from its own folder if another program holds a file.
use lalia_start::{Version, first};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    App,
    Version(u64),
    Parked,
}

impl Place {
    pub fn path(self, versions: &Path) -> PathBuf {
        match self {
            Self::App => versions.with_file_name("app"),
            Self::Version(n) => versions.join(n.to_string()),
            Self::Parked => versions.join("app.parked"),
        }
    }
}

pub struct Switch {
    occupied: bool,
    current: Option<u64>,
    usable: bool,
    wanted: u64,
    repair: bool,
    duplicate: bool,
}

impl Switch {
    /// `back` caps the choice after a failure. Never try the same version
    /// twice, even if a second copy has moved it in the meantime.
    pub fn choose(
        occupied: bool,
        active: Option<Version>,
        numbered: &[Version],
        back: Option<u64>,
    ) -> Option<Self> {
        let all = numbered.iter().copied().chain(active);
        let wanted = match back {
            Some(limit) => all
                .filter(|v| v.number <= limit && (v.opened || v.chosen))
                .map(|v| v.number)
                .max(),
            None => first(all),
        }?;
        let current = active.map(|v| v.number);
        let duplicate = numbered.iter().any(|v| Some(v.number) == current);
        Some(Self {
            occupied,
            current,
            usable: active.is_some_and(|v| (v.opened || v.chosen) && v.number < wanted),
            wanted,
            repair: duplicate && active.is_some_and(|v| v.chosen && v.number == wanted),
            duplicate,
        })
    }

    /// Each successful move leaves a complete folder. Never replace a
    /// destination. In particular a cut after the first move leaves the
    /// very same choice in versions as we made with app in place.
    pub fn place(&self, mut rename: impl FnMut(Place, Place) -> bool) -> (u64, Place) {
        use Place::{App, Parked, Version};
        let n = self.wanted;
        let next = Version(n);
        if self.current == Some(n) && !self.repair {
            return (n, App);
        }
        if !self.occupied {
            return (n, if rename(next, App) { App } else { next });
        }
        let back = match self.current {
            Some(old) if old != n => Version(old),
            _ => Parked,
        };
        // A repair unpacked alongside a higher release must not block the
        // upgrade forever. Keep the working app as the way back.
        if self.duplicate && back != Parked && !rename(back, Parked) {
            return (n, next);
        }
        if !rename(App, back) {
            // In particular, another copy has app open.
            if self.usable
                && let Some(old) = self.current
            {
                return (old, App);
            }
            return (n, next);
        }
        if rename(next, App) {
            return (n, App);
        }
        // Do not put a failed version back in the way of recovery.
        if self.usable
            && let Some(old) = self.current
        {
            if rename(back, App) {
                return (old, App);
            }
            return (old, back);
        }
        (n, next)
    }
}
