//! One driver owns all the requests for a large file. Dropping a request
//! stops polling the import before another source can take over its range.
use super::*;
use lalia_proto::files::Grant;
use lalia_proto::link::LocalPath;
use n0_future::{Stream, stream};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;

struct Request<'a> {
    grant: Grant,
    at: u64,
    since: Instant,
    events: Pin<Box<dyn Stream<Item = Result<Piece, End>> + Send + 'a>>,
    buffered: Option<Result<Piece, End>>,
}

impl Request<'_> {
    /// Progress counts payload, including the same count on several proofs.
    /// A late proof, split or seek may have shortened this wire request.
    fn accept(
        &mut self,
        files: &Files,
        piece: Piece,
        missing: &mut ChunkRanges,
        channel: bool,
    ) -> bool {
        let grant = self.grant;
        let mut exchange = files.exchange();
        let Some(end) = exchange.run_end(grant) else {
            return true;
        };
        let to = match piece {
            Piece::Done => end,
            Piece::Through(to) => to.min(end),
        };
        let from = self.at;
        while self.at < to {
            let next = (self.at + PIECE).min(to);
            if !exchange.credit(grant, next, self.since.elapsed()) {
                break;
            }
            self.at = next;
        }
        if from < self.at {
            let come = pieces(&(from..self.at));
            *missing = &*missing - &come;
            files.come_through(grant.fetch, come, channel);
        }
        if self.at == end {
            exchange.end_run(grant);
            return true;
        }
        let half = grant.start + (end - grant.start).div_ceil(2);
        self.at < to || (from < half && self.at >= half)
    }
}

enum Piece {
    Through(u64),
    Done,
}

enum ConnectionState<'a> {
    Dial(Pin<Box<dyn Future<Output = Result<Dialled, End>> + Send + 'a>>),
    Ready(Dialled),
}

struct Source<'a> {
    fetch: Fetch,
    path: LocalPath,
    state: ConnectionState<'a>,
    sent: usize,
    requests: VecDeque<Request<'a>>,
}

enum Event {
    Proved(Dialled),
    Received(Piece),
}

fn dial(transport: &dyn link_io::Transport, fetch: Fetch) -> ConnectionState<'_> {
    ConnectionState::Dial(Box::pin(connect(transport, fetch)))
}

impl Source<'_> {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<Event, End>> {
        if let ConnectionState::Dial(proof) = &mut self.state {
            return proof.as_mut().poll(cx).map_ok(Event::Proved);
        }
        // Open the next request at half way. Taking its first event sends
        // the question and lets QUIC fill the receive window during this run.
        if let Some(queued) = self.requests.get_mut(1)
            && queued.buffered.is_none()
            && let Poll::Ready(event) = queued.events.as_mut().poll_next(cx)
        {
            queued.buffered = event;
        }
        let Some(head) = self.requests.front_mut() else {
            return Poll::Pending;
        };
        let event = match head.buffered.take() {
            Some(event) => event,
            None => std::task::ready!(head.events.as_mut().poll_next(cx))
                .ok_or(End::Source(Outcome::Lost { progress: false }))?,
        };
        Poll::Ready(event.map(Event::Received))
    }

    fn retire(&mut self, exchange: &Exchange<Arc<Trust>>) {
        let old = self.requests.front().map(|r| r.grant);
        self.requests
            .retain(|r| exchange.run_end(r.grant).is_some());
        if let Some(head) = self.requests.front_mut()
            && Some(head.grant) != old
        {
            head.since = Instant::now();
        }
    }
}

struct Download<'a> {
    files: &'a Files,
    transport: &'a dyn link_io::Transport,
    store: &'a FsStore,
    sources: VecDeque<Source<'a>>,
    file: FileId,
    size: u64,
}

impl Download<'_> {
    /// Admit late offers, release retired connections and assign the gaps
    /// in one turn of the exchange, without waiting on the network or disk.
    fn assign(&mut self, missing: &ChunkRanges, aim: Option<u64>) -> Result<(), End> {
        let file = self.file;
        let sources = &mut self.sources;
        let gaps: Vec<_> = runs(missing)
            .map(|gap| gap.start..gap.end.min(self.size))
            .collect();
        let starts = locked(&self.files.view).faults.store.is_none()
            && self.files.stopped.borrow().database.is_none();
        let mut exchange = self.files.exchange();
        for fetch in exchange.sources(file) {
            if !sources.iter().any(|s| s.fetch == fetch) {
                sources.push_back(Source {
                    fetch,
                    path: LocalPath::default(),
                    state: dial(self.transport, fetch),
                    sent: 0,
                    requests: VecDeque::new(),
                });
            }
        }
        let mut news = false;
        for source in sources.iter_mut() {
            if let ConnectionState::Ready(conn) = &source.state {
                let route = link_io::file_route(&conn.0, &mut source.path);
                news |= exchange.routed(source.fetch, route);
            }
        }
        let mut left = Vec::new();
        sources.retain(|s| {
            let keep = exchange.is_up(s.fetch.link)
                && exchange.goes_on(s.fetch, starts)
                && !(starts && exchange.release(s.fetch));
            if !keep {
                left.push(s.fetch);
            }
            keep
        });
        if sources.is_empty() {
            return Err(End::Source(Outcome::Cancelled));
        }
        for fetch in left {
            exchange.finished(fetch.link.peer, Outcome::Cancelled);
            news = true;
        }
        if news {
            self.files.exchange_changed();
        }
        let urgent = aim.and_then(|at| {
            let gap = next_run(missing, at)?;
            (at / PIECE * PIECE..at.saturating_add(NEAR))
                .contains(&gap.start)
                .then_some(gap.start)
        });
        if let Some(at) = urgent {
            exchange.seek(file, at);
        }
        for source in sources.iter_mut() {
            if source.sent >= RUNS && exchange.redial(source.fetch) {
                source.requests.clear();
                source.state = dial(self.transport, source.fetch);
                source.sent = 0;
            }
        }
        while let Some(grant) = exchange.grant(file, &gaps, urgent.or(aim)) {
            let source = sources.iter_mut().find(|s| s.fetch == grant.fetch).unwrap();
            let ConnectionState::Ready(conn) = &source.state else {
                unreachable!()
            };
            source
                .requests
                .push_back(self.files.request(self.store, &conn.0, grant));
            source.sent += 1;
        }
        // No import is polled during allocation. Dispose of all
        // obsolete writers before the first poll of any new one.
        for source in sources {
            source.retire(&exchange);
        }
        Ok(())
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<Event, End>> {
        for (i, source) in self.sources.iter_mut().enumerate() {
            if let Poll::Ready(item) = source.poll(cx) {
                // Leave the reporting source at the back for the next poll.
                self.sources.rotate_left(i + 1);
                return Poll::Ready(item);
            }
        }
        Poll::Pending
    }
}

impl Files {
    pub(super) async fn many(
        &self,
        transport: &dyn link_io::Transport,
        first: Fetch,
        channel: bool,
    ) -> Result<Fetch, End> {
        let file = first.file;
        let mut download = Download {
            files: self,
            transport,
            store: self.store().await?,
            sources: VecDeque::new(),
            file,
            size: first.size,
        };
        let all = ChunkRanges::bytes(0..first.size);
        let mut missing = &all - &self.parts(file, 0).await?;
        let mut wake = self.wake.subscribe();
        let mut aims = self.aims.subscribe();
        self.exchange().restored(first);
        self.exchange_changed();
        let mut schedule = true;
        loop {
            if schedule {
                wake.borrow_and_update();
                let aim = aims.borrow_and_update().place(file.hash);
                download.assign(&missing, aim)?;
            }
            let event = tokio::select! {
                biased;
                _ = wake.changed() => {schedule = true; continue;}
                _ = aims.changed() => {schedule = true; continue;}
                next = poll_fn(|cx| download.poll(cx)) => next,
            };
            let source = download.sources.back_mut().unwrap();
            let fetch = source.fetch;
            let failure = match event {
                Err(End::Source(outcome)) => Some(outcome),
                Err(other) => return Err(other),
                Ok(Event::Proved(conn)) => {
                    let route = link_io::file_route(&conn.0, &mut source.path);
                    let mut exchange = self.exchange();
                    exchange.routed(fetch, route);
                    if exchange.proved(fetch) {
                        source.state = ConnectionState::Ready(conn);
                        self.exchange_changed();
                        schedule = true;
                        None
                    } else {
                        Some(Outcome::Cancelled)
                    }
                }
                Ok(Event::Received(piece)) => {
                    let head = source.requests.front_mut().unwrap();
                    if head.grant.last {
                        // Only the last, already credited piece is repeated.
                        debug_assert!(matches!(piece, Piece::Done));
                        return Ok(fetch);
                    }
                    schedule = head.accept(self, piece, &mut missing, channel);
                    None
                }
            };
            if let Some(outcome) = failure {
                download.sources.pop_back();
                let mut exchange = self.exchange();
                if exchange.sources(file).nth(1).is_none() {
                    return Err(End::Failed(fetch.link.peer, outcome));
                }
                exchange.finished(fetch.link.peer, outcome);
                self.exchange_changed();
                schedule = true;
            }
            if missing.is_empty() && schedule {
                // A cut may have left verified data in an import queue.
                missing = &all - &self.parts(file, 0).await?;
            }
        }
    }

    fn request<'a>(&'a self, store: &FsStore, conn: &Connection, grant: Grant) -> Request<'a> {
        let ranges = if grant.last {
            ChunkRanges::bytes(grant.start..)
        } else {
            ChunkRanges::bytes(grant.start..grant.end)
        };
        let hash = grant.fetch.file.hash;
        let request = GetRequest::builder().root(ranges).build(blob(hash));
        let input = store.remote().execute_get(conn.clone(), request).stream();
        self.requested(grant.fetch.link.peer, hash, grant.start);
        let events = stream::unfold((input, grant.start), move |(mut input, at)| async move {
            self.before_piece().await;
            let next = loop {
                match input.next().await {
                    Some(GetProgressItem::Progress(bytes)) => {
                        let end = grant.start.saturating_add(bytes / PIECE * PIECE);
                        if end > at && end < grant.end {
                            break Ok(Piece::Through(end));
                        }
                    }
                    Some(GetProgressItem::Done(_)) => break Ok(Piece::Done),
                    // Exchange keeps progress across all runs and redials.
                    Some(GetProgressItem::Error(e)) => break Err(judge(e, false)),
                    None => {
                        break Err(End::Source(Outcome::Lost { progress: false }));
                    }
                }
            };
            let at = match next {
                Ok(Piece::Through(end)) => end,
                _ => at,
            };
            Some((next, (input, at)))
        });
        Request {
            grant,
            at: grant.start,
            since: Instant::now(),
            events: Box::pin(events),
            buffered: None,
        }
    }
}
