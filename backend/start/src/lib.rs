//! The decisions of tool/start/linux.c. A starter never judges failures:
//! only a version which opened the profile can put another version aside.

pub mod windows;

/// A folder with a program. A `.failed` mark alone counts as neither mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub number: u64,
    pub chosen: bool,
    pub opened: bool,
}

impl Version {
    fn marked(self) -> bool {
        self.chosen || self.opened
    }
}

/// No mark at all, as after a partial copy by hand: try the highest folder.
pub fn first(versions: impl IntoIterator<Item = Version>) -> Option<u64> {
    versions
        .into_iter()
        .max_by_key(|v| (v.marked(), v.number))
        .map(|v| v.number)
}

#[derive(Debug, Default)]
pub struct Start {
    failed: String,
}

/// Take this decision afresh before *each* start. In particular an older
/// version that is itself unproven must also be watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    number: u64,
    watch: bool,
    older: Option<u64>,
}

impl Run {
    pub fn new(number: u64, versions: impl IntoIterator<Item = Version>) -> Self {
        let mut run = Self {
            number,
            watch: true,
            older: None,
        };
        for v in versions {
            if v.number == number && v.opened {
                return Self {
                    number,
                    watch: false,
                    older: None,
                };
            }
            if v.number < number && v.marked() {
                run.older = run.older.max(Some(v.number));
            }
        }
        run
    }

    pub fn watch(self) -> bool {
        self.watch
    }

    /// Set `LALIA_OLDER=1` only in this case.
    pub fn has_older(self) -> bool {
        self.older.is_some()
    }
}

impl Start {
    /// `LALIA_FAILED`, replacing anything inherited from outside.
    pub fn failed(&self) -> Option<&str> {
        (!self.failed.is_empty()).then_some(&self.failed)
    }

    /// The program ended. Check `.opened` *now*. Even 75 and SIGKILL go
    /// back here; they differ only in what the older version does next.
    pub fn ended(&mut self, run: Run, code: u32, told: bool, opened: bool) -> Option<u64> {
        let older = run.older?;
        if code == 0 || told || opened {
            return None;
        }
        if !self.failed.is_empty() {
            self.failed.push(' ');
        }
        self.failed.push_str(&format!("{}:{code}", run.number));
        Some(older)
    }
}
