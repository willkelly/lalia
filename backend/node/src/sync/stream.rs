//! One task per audience. The writer lock covers each nonblocking transport
//! poll and its consequences, including the final byte of a Done reply.
use std::future::poll_fn;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll, ready};

use lalia_core::sync::{Action, Damaged};
use lalia_proto::link::{Failure, Frame, Handle};
use lalia_proto::sync::pair::{Event as PairEvent, Reason, Start};
use lalia_proto::sync::walk::{Effect, Event, Walk};
use lalia_proto::sync::{Key, Message, Open, Outcome, Push, Range, T};
use tokio_util::sync::CancellationToken;

use super::{Node, State, alerts::Walking, facts::Observation as O};
use crate::link_io::{AudienceStream, IoFuture, Socket};

type Result<T> = std::result::Result<T, Option<Reason>>;

pub(super) fn local(error: impl std::fmt::Display) -> Reason {
    tracing::error!(%error, "audience stream failed");
    Reason::Local
}

/// A peer that names a local fault speaks of its own store, not of ours.
fn reported(why: Option<Reason>) -> Option<Reason> {
    if why == Some(Reason::Local) {
        Some(Reason::PeerFailed)
    } else {
        why
    }
}

pub(super) fn reset(mut io: AudienceStream, why: Reason) {
    io.send.reset(why);
    io.recv.stop(why);
}

#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    offset: usize,
}

impl Buffer {
    fn read(&mut self, io: &mut AudienceStream, cx: &mut Context<'_>) -> Poll<Result<Message>> {
        if self.bytes.is_empty() {
            self.bytes.resize(4, 0);
        }
        let n = ready!(io.recv.poll_read(cx, &mut self.bytes[self.offset..])).map_err(reported)?;
        if n == 0 {
            return Poll::Ready(Err(None));
        }
        self.offset += n;
        if self.offset == 4 {
            let prefix = self.bytes[..4].try_into().unwrap();
            let len = Frame::body_length(prefix).map_err(|_| Reason::Protocol)?;
            self.bytes.resize(4 + len, 0);
        } else if self.offset == self.bytes.len() {
            self.offset = 0;
            let raw = std::mem::take(&mut self.bytes);
            return Poll::Ready(Message::decode(&raw).map_err(|_| Some(Reason::Protocol)));
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn queue(&mut self, message: Message) -> Result<()> {
        self.bytes = message.encode().map_err(local)?;
        self.offset = 0;
        Ok(())
    }
}

/// Start accepting on both ends before network traffic can yield. One
/// accept per turn leaves room for the network reader and writer too.
pub(super) async fn with_accept(
    weak: &Weak<Node>,
    h: Handle,
    socket: &Arc<dyn Socket>,
    cancel: &CancellationToken,
    traffic: impl Future<Output = Failure>,
) -> Failure {
    let mut next = socket.audience_stream(false);
    let mut traffic = std::pin::pin!(traffic);
    poll_fn(|cx| {
        let Some(node) = weak.upgrade() else {
            return Poll::Ready(Failure::Inactive);
        };
        let Ok(writer) = node.state.lock() else {
            return Poll::Ready(Failure::Inactive);
        };
        if cancel.is_cancelled() {
            return Poll::Ready(Failure::Cancelled);
        }
        if let Poll::Ready(result) = next.as_mut().poll(cx) {
            let Ok(io) = result else {
                return Poll::Ready(Failure::Transport);
            };
            node.tasks
                .spawn(incoming(weak.clone(), h, io, cancel.clone()));
            next = socket.audience_stream(false);
            cx.waker().wake_by_ref();
        }
        drop(writer);
        traffic.as_mut().poll(cx)
    })
    .await
}

async fn incoming(weak: Weak<Node>, h: Handle, io: AudienceStream, cancel: CancellationToken) {
    let mut pending = Some(io);
    let mut input = Buffer::default();
    let bound = poll_fn(|cx| {
        let node = weak.upgrade().ok_or(Some(Reason::Local))?;
        let mut state = node.state.lock().map_err(|_| Some(Reason::Local))?;
        if cancel.is_cancelled() || state.devices.socket(h).is_none() {
            return Poll::Ready(Err(Some(Reason::Restart)));
        }
        let Message::Open(o) = ready!(input.read(pending.as_mut().unwrap(), cx))? else {
            return Poll::Ready(Err(Some(Reason::Protocol)));
        };
        let start = state
            .pair_event(h.peer, o.audience, PairEvent::Open(h, o))?
            .ok_or(Reason::Local)?;
        let live = state.live(start)?;
        live.io = pending.take();
        Poll::Ready(Ok(start))
    })
    .await;
    match bound {
        Ok(start) => run(weak, start, None).await,
        Err(why) => reset(pending.take().unwrap(), why.unwrap_or(Reason::Local)),
    }
}

pub(super) fn open(owner: &Weak<Node>, socket: Arc<dyn Socket>, start: Start, open: Open) {
    let Some(node) = owner.upgrade() else { return };
    let io: IoFuture<'static, _> = Box::pin(async move { socket.audience_stream(true).await });
    node.tasks
        .spawn(run(owner.clone(), start, Some((io, open))));
}

type Opening = (IoFuture<'static, AudienceStream>, Open);

#[derive(Default)]
struct Driver {
    opening: Option<Opening>,
    input: Buffer,
    output: Buffer,
    walk: Option<Walk>,
    /// As long as there is a walk.
    walking: Option<Walking>,
    /// The next page of keys, left for the next turn.
    page: Option<(Range, Option<Key>)>,
    push: Option<Push>,
    ack: Option<(Message, usize)>,
}

async fn run(weak: Weak<Node>, start: Start, opening: Option<Opening>) {
    let mut driver = Driver {
        opening,
        ..Default::default()
    };
    poll_fn(|cx| {
        let Some(node) = weak.upgrade() else {
            return Poll::Ready(());
        };
        let Ok(mut state) = node.state.lock() else {
            return Poll::Ready(());
        };
        match driver.turn(&mut state, start, cx) {
            Ok(()) => Poll::Pending,
            Err(why) => {
                driver.walking = None;
                state.ended(start.binding, why);
                Poll::Ready(())
            }
        }
    })
    .await;
}

/// Withdraw damage that this read has met, then start again without it.
fn checked<T>(state: &mut State, result: anyhow::Result<T>) -> Result<T> {
    match state.checked(result) {
        Err(e) if e.is::<Damaged>() => Err(Some(Reason::Restart)),
        other => other.map_err(|e| Some(local(e))),
    }
}

impl Driver {
    fn turn(&mut self, state: &mut State, start: Start, cx: &mut Context<'_>) -> Result<()> {
        let live = state.live(start)?;
        live.wake = Some(cx.waker().clone());
        if let Some((next, open)) = &mut self.opening {
            let Poll::Ready(result) = next.as_mut().poll(cx) else {
                return Ok(());
            };
            live.io = Some(result.map_err(|error| {
                tracing::debug!(%error, "opening audience stream");
                None
            })?);
            self.output.queue(Message::Open(*open))?;
            self.opening = None;
        } else if self.walk.is_none() && self.push.is_none() && self.output.bytes.is_empty() {
            let read = state.store.sync().map_err(local)?;
            let result = Walk::begin(start, &state.devices.keeper, read.trust());
            state.observer.record(|| O::Begin(&start, &result));
            let (walk, first) = result?;
            self.walk = Some(walk);
            self.walking = Some(state.catch_up.begin());
            self.walk_effect(state, start, first)?;
        } else if let Some((range, before)) = self.page.take() {
            self.walk_effect(state, start, Effect::Keys(range, before))?;
            cx.waker().wake_by_ref();
        }

        let live = state.live(start)?;
        if let Poll::Ready(frame) = self.input.read(live.io.as_mut().ok_or(Reason::Local)?, cx) {
            let frame = frame?;
            if self.push.is_some() {
                self.receive_push(state, start, frame)?;
            } else {
                self.step(state, start, Event::Frame(frame))?;
            }
            cx.waker().wake_by_ref();
        }
        if let Some(push) = &mut self.push
            && push.ready()
            && state.live(start)?.dirty
        {
            if let Some(frame) = page(state, start, push)? {
                self.output.queue(frame)?;
            } else if state.live(start)?.dirty {
                cx.waker().wake_by_ref();
            }
        }
        // Only a started frame takes precedence over an answer. Retain
        // bounded Ack metadata, never a second encoded frame across Pending.
        let answering = self.ack.is_some() && self.output.offset == 0;
        let encoded;
        let (bytes, offset) = if let Some((ack, offset)) = &mut self.ack
            && answering
        {
            encoded = ack.encode().map_err(local)?;
            (&encoded, offset)
        } else {
            (&self.output.bytes, &mut self.output.offset)
        };
        if bytes.is_empty() {
            return Ok(());
        }
        let io = state.live(start)?.io.as_mut().ok_or(Reason::Local)?;
        let result = io.send.poll_write(cx, &bytes[*offset..]);
        state
            .observer
            .record(|| O::Write(&start, bytes, *offset, result));
        if let Poll::Ready(n) = result {
            let n = n.map_err(reported)?;
            if n == 0 {
                return Err(None);
            }
            *offset += n;
            if *offset == bytes.len() {
                if answering {
                    self.ack = None;
                    let push = self.push.as_mut().unwrap();
                    push.answered();
                    state.observer.record(|| O::Answered(&start, push));
                } else {
                    self.output = Buffer::default();
                    if self.walk.is_some() {
                        self.step(state, start, Event::Sent)?;
                    }
                }
            }
            cx.waker().wake_by_ref();
        }
        Ok(())
    }

    fn step(&mut self, state: &mut State, start: Start, event: Event) -> Result<()> {
        let read = state.store.sync().map_err(local)?;
        let walk = self.walk.as_mut().ok_or(Reason::Protocol)?;
        state.observer.record(|| O::WalkInput(&start, walk, &event));
        let next = walk.step(read.trust(), event);
        state.observer.record(|| O::WalkResult(&start, walk, &next));
        self.walk_effect(state, start, next?)
    }

    fn walk_effect(&mut self, state: &mut State, start: Start, mut effect: Effect) -> Result<()> {
        let b = start.binding;
        let session = b.id;
        let a = session.audience;
        let mut paged = false;
        loop {
            let read = state.store.sync().map_err(local)?;
            let event = match effect {
                Effect::Read => return Ok(()),
                Effect::Send(frame) => return self.output.queue(frame),
                Effect::Fingerprint(r) => {
                    Event::Fingerprint(read.fingerprint(a, r).map_err(local)?)
                }
                Effect::Children([lo, hi]) => Event::Children([
                    read.fingerprint(a, lo).map_err(local)?,
                    read.fingerprint(a, hi).map_err(local)?,
                ]),
                // Many pages in a row can hold nothing to send. One page per
                // turn lets other work have the lock in between.
                Effect::Keys(r, before) if paged => {
                    self.page = Some((r, before));
                    return Ok(());
                }
                Effect::Keys(r, before) => {
                    paged = true;
                    let rows = read.keys(a, r, before, T);
                    Event::Keys(checked(state, rows)?)
                }
                Effect::Original(key) => {
                    let env = read.verified(a, key.id());
                    Event::Original(checked(state, env)?)
                }
                Effect::Commit(input) => {
                    let before = state.store.arrival().map_err(local)?;
                    let outcomes = state.receive(session, input).map_err(local)?;
                    let after = state.store.arrival().map_err(local)?;
                    state.catch_up.brought(before, after);
                    state.live(start)?;
                    Event::Committed(outcomes)
                }
                Effect::Complete(done) => {
                    if done.clean_through.is_some() || done.full_cut.is_some() {
                        state
                            .restage(|s| {
                                s.apply(Action::Complete {
                                    session,
                                    clean_through: done.clean_through,
                                    full_cut: done.full_cut,
                                })
                            })
                            .map_err(local)?;
                        state.live(start)?;
                    }
                    state.pair_notice(
                        session.peer,
                        a,
                        PairEvent::Done(b, done.scope, done.complete),
                    );
                    state.live(start)?;
                    self.walk = None;
                    self.walking = None;
                    self.push = Some(done.push);
                    return Ok(());
                }
            };
            let read = state.store.sync().map_err(local)?;
            let walk = self.walk.as_mut().unwrap();
            state.observer.record(|| O::WalkInput(&start, walk, &event));
            let next = walk.step(read.trust(), event);
            state.observer.record(|| O::WalkResult(&start, walk, &next));
            effect = next?;
        }
    }

    fn receive_push(&mut self, state: &mut State, start: Start, frame: Message) -> Result<()> {
        let b = start.binding;
        let session = b.id;
        let read = state.store.sync().map_err(local)?;
        let push = self.push.as_mut().unwrap();
        state.observer.record(|| O::PushInput(&start, push, &frame));
        let refused = if let Message::Records(batch) = frame {
            let input = push.receive(read.trust(), batch);
            state.observer.record(|| O::Receive(&start, push, &input));
            let outcomes = state.receive(session, input?).map_err(local)?;
            state.live(start)?;
            let ack = push.committed(&outcomes);
            state
                .observer
                .record(|| O::Committed(&start, push, &outcomes, &ack));
            self.ack = Some((ack?, 0));
            outcomes.contains(&Outcome::RefusedCap)
        } else if let Message::Ack(acks) = frame
            && self.output.bytes.is_empty()
        {
            let credit = push.acknowledge(&state.devices.keeper, read.trust(), &acks);
            state
                .observer
                .record(|| O::Acknowledge(&start, push, &acks, &credit));
            let credit = credit?;
            if !credit.ids.is_empty() {
                state
                    .restage(|s| {
                        s.apply(Action::Credit {
                            session,
                            ids: credit.ids.clone(),
                        })
                    })
                    .map_err(local)?;
                state.observer.record(|| O::Credited(&start, &credit.ids));
                state.live(start)?;
            }
            credit.refused
        } else {
            return Err(Some(Reason::Protocol));
        };
        if refused {
            state.pair_notice(session.peer, session.audience, PairEvent::Refused(b));
        }
        Ok(())
    }
}

fn page(state: &mut State, start: Start, push: &mut Push) -> Result<Option<Message>> {
    let a = start.binding.id.audience;
    let read = state.store.sync().map_err(local)?;
    let high = read.high_water(a).map_err(local)?;
    let rows = read.inclusions(a, push.cursor(), T).map_err(local)?;
    state
        .observer
        .record(|| O::PushPage(&start, push, high, &rows));
    let mut end = (rows.len() < T).then_some(high);
    for row in rows {
        let due = push.due(row.origin, row.set);
        state.observer.record(|| O::Due(&start, &row, due));
        let env = if due {
            let env = state.store.sync().map_err(local)?.verified(a, row.key.id());
            checked(state, env)?
        } else {
            None
        };
        let included = push.include(row.sequence, row.origin, row.set, row.key, env.as_ref());
        state
            .observer
            .record(|| O::Include(&start, &row, env.as_ref(), included));
        if !included? {
            end = None;
            break;
        }
    }
    let frame = push.flush(end);
    state
        .observer
        .record(|| O::Flush(&start, push, end, &frame));
    let frame = frame?;
    // Cursor advancement on an all-skipped page is just as real as an Ack.
    // A commit after this check sets dirty again under the same lock.
    let live = state.live(start)?;
    let was = std::mem::replace(&mut live.dirty, push.cursor() < high);
    if was && !live.dirty {
        state.progress.send_replace(());
    }
    Ok(frame)
}
