//! Decisions for one file. Its driver drops obsolete requests before polling
//! another one. Only accepted proofs count as progress through this chat.
use super::*;
use std::net::{IpAddr, Ipv4Addr};
use std::ops::Range;
use std::time::Duration;

pub const PIECE: u64 = 16 << 10;
pub(super) const SOURCES: usize = 4;
const RUN: u64 = 16 << 20;
const WINDOW: u64 = 2 * SOURCES as u64 * RUN;
const NEAR: u64 = 1 << 20;

/// Cost of a selected path. Never used as evidence of access.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum FileRoute {
    #[default]
    Unknown,
    Relay(String),
    V4(Ipv4Addr),
    V6([u8; 8]),
    Local,
}

impl FileRoute {
    pub fn outside(ip: IpAddr) -> Self {
        match ip.to_canonical() {
            IpAddr::V4(ip) => Self::V4(ip),
            IpAddr::V6(ip) => Self::V6(ip.octets()[..8].try_into().unwrap()),
        }
    }

    pub(super) fn competes(&self, other: &Self) -> bool {
        *self != Self::Local && self == other
    }

    pub(super) fn direct(&self) -> bool {
        matches!(self, Self::Local | Self::V4(_) | Self::V6(_))
    }
}

/// The original request. Its effective end may move towards its start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Grant {
    id: u64,
    pub fetch: Fetch,
    pub start: u64,
    pub end: u64,
    pub last: bool,
}

#[derive(Clone, Copy, Debug)]
struct Run {
    grant: Grant,
    at: u64,
    end: u64,
}

#[derive(Debug, Default)]
pub(super) struct Work {
    pub(super) restored: bool,
    pub(super) proof: Option<u64>,
    pub(super) last: bool,
    local_moved: bool,
    exhausted: bool,
    rate: u128,
    current: Option<Run>,
    queued: Option<Run>,
}

impl Work {
    pub(super) fn new(restored: bool) -> Self {
        Self {
            restored,
            ..Self::default()
        }
    }

    fn requests(&self) -> impl Iterator<Item = &Run> {
        self.current.iter().chain(&self.queued)
    }

    pub(super) fn active(&self) -> bool {
        self.current.is_some()
    }

    fn remove(&mut self, id: u64) {
        if self.current.is_some_and(|r| r.grant.id == id) {
            self.current = self.queued.take();
        } else if self.queued.is_some_and(|r| r.grant.id == id) {
            self.queued = None;
        }
    }

    fn can_queue(&self) -> bool {
        !self.exhausted
            && self.queued.is_none()
            && self
                .current
                .is_some_and(|r| r.at - r.grant.start >= r.end - r.at)
    }
}

impl<A: Access> Exchange<A> {
    pub(super) fn group(&self, file: FileId) -> impl Iterator<Item = &Running> {
        self.fetching.values().filter(move |r| r.fetch.file == file)
    }

    fn group_mut(&mut self, file: FileId) -> impl Iterator<Item = &mut Running> {
        self.fetching
            .values_mut()
            .filter(move |r| r.fetch.file == file)
    }

    /// The first fetch has restored this chat's saved prefix. Helpers now
    /// join that same driver, including those that offer the file later.
    pub fn restored(&mut self, fetch: Fetch) {
        if let Some(r) = self.fetching.get_mut(&fetch.link.peer)
            && r.fetch == fetch
            && fetch.size > SMALL
        {
            r.work.restored = true;
        }
    }

    pub fn sources(&self, file: FileId) -> impl Iterator<Item = Fetch> + '_ {
        self.group(file).map(|r| r.fetch)
    }

    /// The connection reached the giver's request limit. Finish its existing
    /// runs without prefetching, then require a new proof on the replacement.
    pub fn redial(&mut self, fetch: Fetch) -> bool {
        if let Some(r) = self.fetching.get_mut(&fetch.link.peer)
            && r.fetch == fetch
        {
            if r.work.active() {
                r.work.exhausted = true;
                return false;
            }
            r.work = Work::new(true);
            return true;
        }
        false
    }

    /// Resample when work changes hands. A rate belongs to one route.
    pub fn routed(&mut self, fetch: Fetch, route: FileRoute) -> bool {
        if let Some(r) = self.fetching.get_mut(&fetch.link.peer)
            && r.fetch == fetch
            && r.route != route
        {
            r.route = route;
            r.work.rate = 0;
            return true;
        }
        false
    }

    fn first_turn(&self, fetch: Fetch) -> bool {
        !self
            .group(fetch.file)
            .any(|r| r.fetch.attempt < fetch.attempt)
    }

    /// A call shares our receiving line with every outside giver.
    pub fn set_in_call(&mut self, joined: bool) {
        self.in_call = joined;
    }

    /// Whether outside helpers currently give way to a call.
    pub fn in_call(&self) -> bool {
        self.in_call
    }

    // During a call at most one far giver works on a file: the earliest
    // giver whose disk answers. Local helpers may still work alongside it.
    pub(super) fn yields_to_call(&self, fetch: Fetch, route: &FileRoute) -> bool {
        self.in_call()
            && *route != FileRoute::Local
            && self
                .group(fetch.file)
                .any(|r| !r.waits && r.fetch.attempt < fetch.attempt)
    }

    /// The oldest remaining source has the file's ordinary turn. A helper
    /// yields its device or far link to a first turn at a run boundary.
    pub fn yields(&self, fetch: Fetch) -> bool {
        let Some(me) = self.fetching.get(&fetch.link.peer) else {
            return true;
        };
        if self.first_turn(fetch) {
            return false;
        }
        if self.yields_to_call(fetch, &me.route) {
            return true;
        }
        // Two helpers can move onto the same path after admission. Keep
        // the earlier one unless the path now has a file's first turn.
        self.fetching.values().any(|r| {
            me.route.competes(&r.route)
                && (r.fetch.attempt < fetch.attempt || self.first_turn(r.fetch))
        }) || self.unattended(fetch.link.peer)
    }

    /// Release a helper's device for another file. If only the path is
    /// occupied, keep its proof: redialling could find the same busy path.
    pub fn release(&self, fetch: Fetch) -> bool {
        self.fetching.get(&fetch.link.peer).is_some_and(|r| {
            r.fetch == fetch
                && !r.work.active()
                && !self.first_turn(fetch)
                && self.unattended(fetch.link.peer)
        })
    }

    pub(super) fn unattended(&self, peer: DeviceId) -> bool {
        self.wanted.iter().any(|&(file, _, _)| {
            !self.fetching(file.hash)
                && self.lacks(file, peer)
                && self.links.iter().any(|(link, linked)| {
                    link.peer == peer
                        && matches!(
                            linked.sources.get(&file),
                            Some(Source::Yes | Source::Failed)
                        )
                })
        })
    }

    fn eligible(&self, file: FileId, urgent: bool) -> impl Iterator<Item = &Running> {
        let ready = move |r: &&Running| {
            r.work.proof.is_some()
                && self.goes_on(r.fetch, false)
                && self.is_up(r.fetch.link)
                && !self.yields(r.fetch)
        };
        let mut local = false;
        let mut all_wait = true;
        for source in self.group(file).filter(ready).filter(|r| !r.waits) {
            local |= source.route == FileRoute::Local;
            all_wait = false;
        }
        self.group(file).filter(ready).filter(move |r| {
            (all_wait || !r.waits)
                && (urgent || !local || r.route == FileRoute::Local || !r.work.local_moved)
        })
    }

    /// A pending read needs this missing piece now. Retire the old grants
    /// before starting the new one. Repeated reads near its head can wait.
    pub fn seek(&mut self, file: FileId, at: u64) {
        let Some((fast, rate)) = self
            .eligible(file, true)
            .min_by_key(|r| (Reverse(r.work.rate), r.work.proof))
            .map(|r| (r.fetch, r.work.rate))
        else {
            return;
        };
        if self.eligible(file, true).any(|r| {
            (r.fetch == fast || rate < 2 * r.work.rate)
                && r.work.current.is_some_and(|run| {
                    at < run.end && (run.at..=run.at.saturating_add(NEAR)).contains(&at)
                })
        }) {
            return;
        }
        for r in self.group_mut(file) {
            if r.work.last {
                continue;
            }
            if r.fetch == fast
                || r.work
                    .current
                    .is_some_and(|run| (run.at..run.end).contains(&at))
            {
                r.work.current = None;
                r.work.queued = None;
            } else if r
                .work
                .queued
                .is_some_and(|run| (run.at..run.end).contains(&at))
            {
                r.work.queued = None;
            }
        }
    }

    /// The first giver may already be streaming an entire film when the
    /// second proof comes in. Free its distant tail for ordinary allocation.
    pub(super) fn share(&mut self, fetch: Fetch) {
        // A proved helper can have to yield its path just now. When the
        // path is free again, it can start without a second size proof.
        if self
            .group(fetch.file)
            .filter(|r| r.work.proof.is_some())
            .nth(1)
            .is_some()
        {
            let limit = limit(fetch.size);
            for source in self.group_mut(fetch.file) {
                let work = &mut source.work;
                for run in work.current.iter_mut().chain(&mut work.queued) {
                    run.end = run.end.min(run.at.saturating_add(limit));
                }
            }
        }
    }

    /// Missing intervals are ordered, piece-aligned and clipped to the file.
    /// The driver holds the only copy of this chat's verified coverage.
    pub fn grant(
        &mut self,
        file: FileId,
        missing: &[Range<u64>],
        aim: Option<u64>,
    ) -> Option<Grant> {
        // Don't wait for a whole run when a call starts, a local path goes
        // outside or a disk comes back. Keep the proof: the Link may still
        // look local, so dropping the connection could cause a dial loop.
        if self.in_call {
            let pause: Vec<_> = self
                .group(file)
                .filter(|r| {
                    r.work.active() && !r.work.last && self.yields_to_call(r.fetch, &r.route)
                })
                .map(|r| r.fetch.link.peer)
                .collect();
            for peer in pause {
                let work = &mut self.fetching.get_mut(&peer).unwrap().work;
                work.current = None;
                work.queued = None;
            }
        }
        // The final open request can also be waiting on a disk. Its piece
        // has already been credited, but one giver still has to finish it.
        let last = self
            .group(file)
            .find(|r| r.work.last)
            .map(|r| (r.fetch, r.waits));
        if let Some((fetch, waits)) = last {
            if !waits || !self.eligible(file, false).any(|r| !r.waits) {
                return None;
            }
            let work = &mut self.fetching.get_mut(&fetch.link.peer)?.work;
            work.last = false;
            work.current = None;
        }
        let waiting = aim.filter(|at| missing.iter().any(|gap| gap.contains(at)));
        let urgent = waiting.is_some_and(|at| {
            !self
                .group(file)
                .flat_map(|r| r.work.requests())
                .any(|r| (r.at..r.end).contains(&at))
        });
        let source = self
            .eligible(file, urgent)
            .filter(|r| !r.work.active() || r.work.can_queue())
            .min_by_key(|r| (r.work.active(), Reverse(r.work.rate), r.work.proof))?;
        let fetch = source.fetch;
        let idle = !source.work.active();
        let size = fetch.size;
        let mut held: Vec<_> = self
            .group(file)
            .flat_map(|r| r.work.requests())
            .copied()
            .collect();
        held.sort_by_key(|r| r.at);
        let last = missing.is_empty();
        let place = aim.unwrap_or(0) / PIECE * PIECE;
        let shared = self.group(file).count() > 1;
        let range = if last {
            if !held.is_empty() {
                return None;
            }
            (size - 1) / PIECE * PIECE..size
        } else if let Some(gap) = free(missing, &held, place, shared) {
            if shared {
                gap.start..gap.end.min(gap.start.saturating_add(limit(size)))
            } else {
                gap
            }
        } else {
            if !idle {
                return None;
            }
            let other = held
                .iter()
                .filter(|r| r.at < r.end)
                .max_by_key(|r| r.end - r.at)?;
            let owner = &mut self.fetching.get_mut(&other.grant.fetch.link.peer)?.work;
            if owner.queued.is_some_and(|q| q.grant == other.grant) {
                owner.queued = None;
                other.at..other.end
            } else if other.end - other.at <= PIECE {
                // Even a third ready source may rescue two stalled ones.
                other.at..other.end
            } else {
                let middle = (other.at + (other.end - other.at) / 2).next_multiple_of(PIECE);
                owner.current.as_mut()?.end = middle;
                middle..other.end
            }
        };
        let grant = Grant {
            id: self.next,
            fetch,
            start: range.start,
            end: range.end,
            last,
        };
        self.next += 1;
        let work = &mut self.fetching.get_mut(&fetch.link.peer)?.work;
        work.last = last;
        let run = Run {
            grant,
            at: range.start,
            end: range.end,
        };
        if idle {
            work.current = Some(run);
        } else {
            work.queued = Some(run);
        }
        Some(grant)
    }

    /// None retires a stream. The original end on the wire cannot move.
    pub fn run_end(&self, grant: Grant) -> Option<u64> {
        self.fetching
            .get(&grant.fetch.link.peer)?
            .work
            .requests()
            .find(|r| r.grant == grant)
            .map(|r| r.end)
    }

    /// Credit one verified piece. For a queued request measure elapsed time
    /// from the end of the preceding run, when consumption could start.
    #[must_use]
    pub fn credit(&mut self, grant: Grant, end: u64, elapsed: Duration) -> bool {
        let fetch = grant.fetch;
        if !self.is_up(fetch.link) || !self.goes_on(fetch, false) {
            return false;
        }
        let Some(me) = self.fetching.get_mut(&fetch.link.peer) else {
            return false;
        };
        let Some(run) = me.work.current.as_mut() else {
            return false;
        };
        if run.grant != grant || end != run.at.saturating_add(PIECE).min(run.end) || end <= run.at {
            return false;
        }
        let start = run.at;
        run.at = end;
        me.progress = Some(self.next);
        self.next += 1;
        let local = me.route == FileRoute::Local;
        me.work.rate = u128::from(end - grant.start) * 1_000_000_000 / elapsed.as_nanos().max(1);
        for r in self.group_mut(fetch.file) {
            if let Some(other) = r.work.current
                && other.at == start
                && other.at < other.end
            {
                r.work.remove(other.grant.id);
            }
            if local && r.work.proof.is_none() {
                r.work.local_moved = true;
            }
        }
        true
    }

    /// Called only after the import has ended. A queued request may now write.
    pub fn end_run(&mut self, grant: Grant) {
        if self.run_end(grant).is_none() {
            return;
        }
        let yields = self.yields(grant.fetch);
        for r in self.group_mut(grant.fetch.file) {
            if r.fetch == grant.fetch {
                if yields {
                    r.work.queued = None;
                }
                r.work.remove(grant.id);
            } else if r.progress.is_none_or(|at| at < grant.id) {
                r.work.rate = 0;
            }
        }
    }
}

fn limit(size: u64) -> u64 {
    size.div_ceil(SOURCES as u64)
        .next_multiple_of(PIECE)
        .min(RUN)
}

fn free(missing: &[Range<u64>], held: &[Run], place: u64, shared: bool) -> Option<Range<u64>> {
    for from in [place, 0] {
        // Keep reading ahead even when the player's present read is here.
        // On wrapping, a separate window protects the unbroken beginning.
        let gaps = &missing[missing.partition_point(|gap| gap.end <= from)..];
        let Some(first) = gaps.first() else { continue };
        let window = if shared {
            from.max(first.start).saturating_add(WINDOW)
        } else {
            u64::MAX
        };
        for gap in gaps {
            if gap.start >= window {
                break;
            }
            let mut at = gap.start.max(from);
            for run in held {
                if run.at > at || at >= gap.end {
                    break;
                }
                at = at.max(run.end);
            }
            if at < gap.end.min(window) {
                let next = held.iter().find(|r| r.at > at).map_or(gap.end, |r| r.at);
                return Some(at..next.min(gap.end).min(window));
            }
        }
    }
    None
}
