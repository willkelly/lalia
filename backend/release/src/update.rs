//! One run of the app. See "States" in doc/design/updates-0.0.4.md.
//! A click belongs to one run. Its replies can arrive after cancellation.

use crate::choice::{Choice, Forget};
use crate::{Answer, Built, File, Manifest};
use std::sync::Arc;

/// The original signed bytes travel with the file, including any lines this
/// build does not understand. The next run checks them anew.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub(crate) number: u64,
    version: String,
    file: File,
    object: Arc<[u8]>,
}

impl Offer {
    pub fn check(
        built: &Built,
        choice: &Choice,
        installed: Option<&Manifest>,
        system: &str,
        object: Vec<u8>,
    ) -> Result<Self, Box<Answer>> {
        let answer = built.answer(choice, &object, installed, system);
        let Answer::Newer { release, file } = answer else {
            return Err(Box::new(answer));
        };
        // The starter orders folders by number, also across generations.
        if release.number <= built.number {
            return Err(Box::new(Answer::SameOrOlder));
        }
        Ok(Self {
            number: release.number,
            version: release.version,
            file,
            object: object.into(),
        })
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn object(&self) -> &[u8] {
        &self.object
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Offline,
    Stopped,
    Damaged,
    Full,
    Permission,
    Disk(std::io::ErrorKind),
    AnotherCopy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request(u64);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Work {
    #[default]
    Idle,
    Asking,
    Loading(Offer, u64),
    Closing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Update {
    offered: Option<Offer>,
    ready: Option<Offer>,
    work: Work,
    clicks: u64,
    busy: bool,
    problem: Option<Problem>,
}

impl Update {
    pub fn start(ready: Option<Offer>) -> Self {
        Self {
            ready,
            ..Self::default()
        }
    }

    pub fn offered(&self) -> Option<&Offer> {
        self.offered.as_ref()
    }

    pub fn ready(&self) -> Option<&Offer> {
        self.ready.as_ref()
    }

    pub fn problem(&self) -> Option<Problem> {
        self.problem
    }

    pub fn offer(&mut self, next: Offer) {
        if !self
            .ready
            .iter()
            .chain(&self.offered)
            .any(|o| o.number >= next.number)
        {
            self.offered = Some(next);
        }
    }

    /// A call or stream cancels the click too. Its end starts nothing.
    pub fn busy(&mut self, busy: bool) {
        self.busy = busy;
        if busy {
            self.work = Work::Idle;
        }
    }

    pub fn removed(&mut self) {
        self.offered = None;
        self.problem = None;
        if !self.closing() {
            self.work = Work::Idle;
        }
    }

    /// The person believes another key now. A click goes too: it was for what is gone.
    pub fn forget(&mut self, now: Forget) {
        self.ready = now.ready;
        self.offered = None;
        self.problem = None;
        self.work = Work::Idle;
    }

    /// Another window judged this version since we last asked. Preserve
    /// every other offer, including a newer one received during a load.
    pub fn put_aside(&mut self, number: u64) {
        let same = |offer: &Offer| offer.number == number;
        if self.ready().is_some_and(same) {
            self.ready = None;
            if self.closing() {
                self.work = Work::Idle;
            }
        }
        if self.offered().is_some_and(same) {
            self.offered = None;
            self.problem = None;
            if self.work == Work::Asking {
                self.cancel();
            }
        }
        if self.target().is_some_and(same) {
            self.cancel();
        }
    }

    pub fn load(&mut self) -> Option<Request> {
        if self.busy || self.work != Work::Idle || self.offered.is_none() {
            return None;
        }
        self.problem = None;
        self.clicks += 1;
        self.work = Work::Asking;
        self.loading()
    }

    pub fn loading(&self) -> Option<Request> {
        matches!(self.work, Work::Asking | Work::Loading(..)).then_some(Request(self.clicks))
    }

    pub fn cancel(&mut self) {
        if self.loading().is_some() {
            self.work = Work::Idle;
        }
    }

    /// The answer to the new `read` that brought a fresh pass. A newer offer
    /// that arrived in the meantime counts too. Once started, the file is fixed.
    pub fn fresh(&mut self, id: Request, next: Offer) -> Option<Offer> {
        if self.loading() != Some(id) || self.work != Work::Asking {
            return None;
        }
        self.offer(next);
        let target = self.offered.clone()?;
        self.work = Work::Loading(target.clone(), 0);
        Some(target)
    }

    pub fn target(&self) -> Option<&Offer> {
        match &self.work {
            Work::Loading(target, _) => Some(target),
            Work::Idle | Work::Asking | Work::Closing => None,
        }
    }

    pub fn progress(&mut self, id: Request, bytes: u64) {
        if self.loading() == Some(id)
            && let Work::Loading(target, received) = &mut self.work
        {
            *received = bytes.min(target.file.size);
        }
    }

    pub fn received(&self) -> u64 {
        match self.work {
            Work::Loading(_, n) => n,
            Work::Idle | Work::Asking | Work::Closing => 0,
        }
    }

    pub fn finish(&mut self, id: Request, result: Result<(), Problem>) {
        if self.loading() != Some(id) {
            return;
        }
        match result {
            Ok(()) => {
                let Some(target) = self.target().cloned() else {
                    return;
                };
                if self.offered.as_ref() == Some(&target) {
                    self.offered = None;
                }
                self.ready = Some(target);
            }
            Err(why) => self.problem = Some(why),
        }
        self.work = Work::Idle;
    }

    pub fn restart(&mut self) -> bool {
        if self.busy || self.work != Work::Idle || self.ready.is_none() {
            return false;
        }
        self.work = Work::Closing;
        true
    }

    pub fn closing(&self) -> bool {
        self.work == Work::Closing
    }

    /// Only an accepted ordinary close may write `.chosen`.
    pub fn closed(&mut self, accepted: bool) -> Option<u64> {
        if !self.closing() {
            return None;
        }
        self.work = Work::Idle;
        self.ready.as_ref().filter(|_| accepted).map(Offer::number)
    }
}
