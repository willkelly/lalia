//! Ownership of a worker profile. See doc/design/desktop-startup.md.
//! Keep one owner under the app data lock. Hold its mutex from reading
//! the record through checking the suspended child. The startup deadline
//! continues to run while acquiring the mutex and during all system calls.
use std::collections::BTreeMap;

pub const WORKER_LIMIT: usize = 16;
const PENDING_LIMIT: usize = 8;

/// The random bits following `lalia.worker.` in the profile name.
pub type Name = u128;
pub type Ticket = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    pub volume_serial: u64,
    pub file_id: [u8; 16],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub folder: Folder,
    pub current: Option<Name>,
    pub pending: Vec<Name>,
    pub removing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Registered,
    Narrowed,
    /// Positive evidence of a different mapping. An unreadable mapping
    /// is an error: retain the intent in that case.
    Conflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Refused,
    /// Cancellation or deadline expiry. Only child cleanup may follow.
    Cancelled,
    /// The owner was lost. No further operations on it are possible.
    Interrupted,
}
pub type Result<T> = std::result::Result<T, Failure>;

/// Outside operations. Bind the implementation to the open data folder.
/// Save atomically; a failed call may have committed. Read back on the
/// next operation. Only a missing record may be reported as `None`.
pub trait System {
    fn folder(&self) -> Folder;
    fn read(&mut self) -> Result<Option<Record>>;
    fn save(&mut self, record: &Record) -> Result<()>;
    fn random_name(&mut self) -> Result<Name>;
    fn lookup(&mut self, name: Name) -> Result<Option<Access>>;
    fn register(&mut self, name: Name) -> Result<()>;
    fn narrow(&mut self, name: Name) -> Result<()>;
    fn verify_tree(&mut self, name: Name) -> Result<bool>;
    fn remove(&mut self, name: Name) -> Result<()>;
    /// Create suspended, check job and token restrictions, and return the
    /// identity actually observed. Retain the job by ticket until stopped.
    fn verify_child(&mut self, name: Name, ticket: Ticket) -> Result<Name>;
    fn resume(&mut self, ticket: Ticket) -> Result<()>;
    /// Request termination without waiting under the owner's mutex.
    /// True means confirmed exit or no child ever created. Otherwise
    /// retain the job and have the exit watcher call Owner::stop again
    /// with this ticket, even if the launch was cancelled. Idempotent.
    fn stop(&mut self, ticket: Ticket) -> Result<bool>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Suspended,
    Running,
    Stopping,
}

#[derive(Clone)]
pub struct Owner<S> {
    system: S,
    children: BTreeMap<Ticket, Stage>,
    serial: Ticket,
    failed: Option<Name>,
    cleaned: bool,
}

impl<S: System> Owner<S> {
    pub fn new(system: S) -> Self {
        Self {
            system,
            children: BTreeMap::new(),
            serial: 0,
            failed: None,
            cleaned: false,
        }
    }

    pub fn system(&self) -> &S {
        &self.system
    }

    pub fn system_mut(&mut self) -> &mut S {
        &mut self.system
    }

    fn read(&mut self) -> Result<Record> {
        let folder = self.system.folder();
        let record = self.system.read()?;
        // A readable but inconsistent record cannot authorize any action.
        // A read error above must leave even a potentially valid intent alone.
        Ok(record
            .filter(|r| r.folder == folder)
            .filter(|record| {
                record.pending.len() <= PENDING_LIMIT
                    && (!record.removing || record.current.is_some())
                    && !record.pending.iter().enumerate().any(|(i, name)| {
                        record.current == Some(*name) || record.pending[..i].contains(name)
                    })
            })
            .unwrap_or(Record {
                folder,
                ..Record::default()
            }))
    }

    fn fresh(&mut self, record: &mut Record) -> Result<Name> {
        if !self.children.is_empty()
            || (record.current.is_some() && record.pending.len() == PENDING_LIMIT)
        {
            return Err(Failure::Refused);
        }
        let name = self.system.random_name()?;
        if record.current == Some(name)
            || record.pending.contains(&name)
            || self.system.lookup(name)?.is_some()
        {
            return Err(Failure::Refused);
        }
        if let Some(old) = record.current.replace(name) {
            record.pending.push(old);
        }
        record.removing = false;
        self.system.save(record)?;
        Ok(name)
    }

    // Both absence and a proven conflict retire our intent. Only absence
    // permits registering this name again during repair.
    fn remove(&mut self, name: Name) -> Result<Option<Access>> {
        let found = self.system.lookup(name)?;
        if matches!(found, None | Some(Access::Conflict)) {
            return Ok(found);
        }
        self.system.remove(name)?;
        match self.system.lookup(name)? {
            absent @ (None | Some(Access::Conflict)) => Ok(absent),
            Some(_) => Err(Failure::Refused),
        }
    }

    /// Once at app launch, before starts. Finish any interrupted uninstall.
    pub fn cleanup(&mut self) -> Result<()> {
        if self.cleaned || !self.children.is_empty() {
            return Err(Failure::Refused);
        }
        self.cleaned = true;
        let record = self.read()?;
        let mut next = record.clone();
        for &name in &record.pending {
            match self.remove(name) {
                Ok(_) => next.pending.retain(|n| *n != name),
                Err(error @ (Failure::Interrupted | Failure::Cancelled)) => return Err(error),
                Err(Failure::Refused) => (),
            }
        }
        if next != record {
            self.system.save(&next)?;
        }
        if next.removing {
            self.finish_removal(next)?;
        }
        Ok(())
    }

    /// The last extension is gone. Never retry the launch's pending list here.
    pub fn remove_last(&mut self) -> Result<()> {
        let mut record = self.read()?;
        if record.current.is_none() {
            return self.off();
        }
        record.removing = true;
        self.system.save(&record)?;
        self.off()?;
        self.finish_removal(record)
    }

    fn finish_removal(&mut self, mut record: Record) -> Result<()> {
        let name = record.current.take().ok_or(Failure::Refused)?;
        self.remove(name)?;
        record.removing = false;
        self.system.save(&record)
    }

    fn prepare(&mut self, name: Name, found: Option<Access>) -> Result<Ticket> {
        if found != Some(Access::Narrowed) {
            if !self.children.is_empty() || found == Some(Access::Conflict) {
                return Err(Failure::Refused);
            }
            if found.is_none() {
                self.system.register(name)?;
            }
            self.system.narrow(name)?;
        }
        if !self.system.verify_tree(name)? {
            return Err(Failure::Refused);
        }
        self.serial = self.serial.checked_add(1).ok_or(Failure::Refused)?;
        let ticket = self.serial;
        self.children.insert(ticket, Stage::Stopping);
        match self.system.verify_child(name, ticket) {
            Ok(token) if token == name => {
                self.children.insert(ticket, Stage::Suspended);
                Ok(ticket)
            }
            Err(Failure::Interrupted) => Err(Failure::Interrupted),
            Err(Failure::Cancelled) => self.cancel(ticket),
            _ => {
                self.stop(ticket)?;
                Err(Failure::Refused)
            }
        }
    }

    pub fn start(&mut self) -> Result<Ticket> {
        if self.children.len() >= WORKER_LIMIT
            || (self.failed.is_some() && !self.children.is_empty())
        {
            return Err(Failure::Refused);
        }
        let mut record = self.read()?;
        let (name, found) = if let Some(name) = record.current {
            let found = self.system.lookup(name)?;
            if found == Some(Access::Conflict) || record.removing {
                return self.rotate(record, found);
            }
            (name, found)
        } else {
            (self.fresh(&mut record)?, None)
        };
        if self.failed != Some(name) {
            match self.prepare(name, found) {
                Err(Failure::Refused) => self.failed = Some(name),
                result => return result,
            }
        }
        if !self.children.is_empty() {
            return Err(Failure::Refused);
        }
        self.failed = None;
        // One repair. Only confirmed absence permits re-registration.
        match self.remove(name) {
            Ok(None) => match self.prepare(name, None) {
                Err(Failure::Refused) => (),
                result => return result,
            },
            Ok(conflict) => return self.rotate(record, conflict),
            Err(error @ (Failure::Interrupted | Failure::Cancelled)) => return Err(error),
            Err(Failure::Refused) => (),
        }
        self.rotate(record, None)
    }

    fn rotate(&mut self, mut record: Record, found: Option<Access>) -> Result<Ticket> {
        if found == Some(Access::Conflict) {
            record.current = None;
            record.removing = false;
            self.system.save(&record)?;
        }
        self.failed = None;
        let new = self.fresh(&mut record)?;
        self.prepare(new, None)
    }

    pub fn resume(&mut self, ticket: Ticket) -> Result<()> {
        if self.children.get(&ticket) != Some(&Stage::Suspended) {
            return Err(Failure::Refused);
        }
        self.children.insert(ticket, Stage::Stopping);
        match self.system.resume(ticket) {
            Ok(()) => {
                self.children.insert(ticket, Stage::Running);
                Ok(())
            }
            Err(Failure::Interrupted) => Err(Failure::Interrupted),
            Err(Failure::Cancelled) => self.cancel(ticket),
            Err(Failure::Refused) => {
                self.stop(ticket)?;
                Err(Failure::Refused)
            }
        }
    }

    fn cancel<T>(&mut self, ticket: Ticket) -> Result<T> {
        // A pending stop must not turn cancellation into a repair attempt.
        match self.stop(ticket) {
            Err(Failure::Interrupted) => Err(Failure::Interrupted),
            _ => Err(Failure::Cancelled),
        }
    }

    pub fn stop(&mut self, ticket: Ticket) -> Result<()> {
        if let Some(stage) = self.children.get_mut(&ticket) {
            *stage = Stage::Stopping;
            if !self.system.stop(ticket)? {
                return Err(Failure::Refused);
            }
            self.children.remove(&ticket);
        }
        Ok(())
    }

    pub fn off(&mut self) -> Result<()> {
        self.children
            .values_mut()
            .for_each(|s| *s = Stage::Stopping);
        let mut result = Ok(());
        for ticket in self.children.keys().copied().collect::<Vec<_>>() {
            match self.stop(ticket) {
                Ok(()) => (),
                Err(Failure::Refused) => result = Err(Failure::Refused),
                Err(error) => return Err(error),
            }
        }
        result
    }
}
