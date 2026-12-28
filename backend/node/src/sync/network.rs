//! One network reader and writer per authenticated Link. Only the first
//! write poll needs exclusion; a started frame always finishes on its Link.
use super::{facts::Observation as O, *};
use crate::device_links::{self, Notification, Presence};
use crate::link_io::{Socket, Streams};
use lalia_proto::link::{Action as Step, Capabilities, Failure, Frame, Handle};
use lalia_proto::roster::RosterState;
use lalia_proto::service::HouseLine;
use lalia_proto::sync::discovery::{AnswerFrame, Reply};
use lalia_proto::sync::pair::{Event, Reason};
use lalia_proto::sync::{Head, Network};
use n0_future::StreamExt;
use std::future::poll_fn;
use std::sync::Weak;
use std::task::{Poll, ready};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

pub(super) fn is_house(roster: &RosterState, peer: DeviceId) -> bool {
    roster.is_device_active(peer)
        && roster.device_owner(peer) == Some(HouseLine::member(roster.network_id(), peer))
}

impl Node {
    /// Apply session changes under the writer. A new peer start
    /// supersedes the old handles without a separate Ended notification.
    pub(crate) fn with_links<T>(
        &self,
        apply: impl FnOnce(&mut Links, &mut Notification) -> T,
    ) -> Result<T, Ended> {
        let mut s = self.state.lock()?;
        let mut change = None;
        let before = s.store.observe_state(false);
        let result = apply(&mut s.devices, &mut change);
        if let Some((h, change)) = change {
            if let device_links::Change::Connected(list) = change {
                let now = s.clock.now_ms();
                if let Err(error) = s.store.remember_hello(h.peer, now, list.as_ref()) {
                    tracing::error!(?error, "cannot save device capabilities");
                }
                if list.as_ref().is_some_and(Capabilities::keeps_files)
                    && is_house(s.store.sync().expect("sync store").trust().roster(), h.peer)
                {
                    s.keeping.insert(h.peer);
                } else {
                    s.keeping.remove(&h.peer);
                }
                s.meetings.met(h.peer, now, list);
                s.work_ready();
            }
            s.contact_changed(h.peer);
            s.store.finish_observation(before, true);
        }
        Ok(result)
    }

    /// Our relays ask the service about every device, so it says more than a
    /// peer that hangs up. A removed device can hear it with nobody online.
    pub(super) fn relay_answered(&self, admitted: bool) -> Result<(), Ended> {
        let mut s = self.state.lock()?;
        let refusals = s.devices.relay_refusals;
        let before = s.store.observe_state(refusals);
        let now = if admitted {
            0
        } else {
            refusals.saturating_add(1)
        };
        s.devices.relay_refusals = now;
        s.store.finish_observation(before, now);
        Ok(())
    }

    pub(crate) fn candidate_input(
        &self,
        h: Handle,
        frame: Network,
    ) -> Result<Option<Frame>, Failure> {
        let mut s = self.state.lock().map_err(|_| Failure::Inactive)?;
        let now = self.driver.clock.now();
        let step = s.devices.keeper.candidate_frame(h, frame, now)?;
        match step {
            Step::Reply(hello) => Ok(Some(hello)),
            Step::Wait => Ok(None),
            Step::Apply(env) => {
                // If this lists the device, the keeper dials it right away.
                s.roster_input(env)?;
                Err(Failure::Inactive)
            }
        }
    }

    pub(crate) async fn network(
        weak: Weak<Self>,
        h: Handle,
        socket: &Arc<dyn Socket>,
        (mut send, mut recv): Streams,
        mut presence: Presence,
        cancel: &CancellationToken,
    ) -> Failure {
        let Some(mut wake) = weak
            .upgrade()
            .and_then(|n| Some(n.state.lock().ok()?.network_wake.subscribe()))
        else {
            return Failure::Inactive;
        };
        let reader = async {
            loop {
                let raw = match device_links::read_raw(&mut recv).await {
                    Ok(raw) => raw,
                    Err(reason) => return reason,
                };
                let Ok(frame) = Network::decode(&raw) else {
                    return Failure::Protocol;
                };
                let Some(node) = weak.upgrade() else {
                    return Failure::Inactive;
                };
                let Ok(mut s) = node.state.lock() else {
                    return Failure::Inactive;
                };
                if cancel.is_cancelled() {
                    return Failure::Cancelled;
                }
                if let Err(why) = s.network_input(&node.driver, h, frame) {
                    return why;
                }
            }
        };
        let writer = async {
            let mut cursor = Cursor::default();
            loop {
                wake.borrow_and_update();
                presence.borrow_and_update();
                let first = poll_fn(|cx| {
                    let node = weak.upgrade().ok_or(Failure::Inactive)?;
                    let mut s = node.state.lock().map_err(|_| Failure::Inactive)?;
                    if cancel.is_cancelled() {
                        return Poll::Ready(Err(Failure::Cancelled));
                    }
                    let mut next = cursor;
                    let Some(frame) = next.next(&mut s, h)? else {
                        return Poll::Pending;
                    };
                    let bytes = frame.encode().map_err(|_| Failure::Transport)?;
                    let result = std::pin::Pin::new(&mut *send).poll_write(cx, &bytes);
                    s.observer
                        .record(|| O::NetworkWrite(h, &frame, &bytes, &result));
                    let n = ready!(result).map_err(|_| Failure::Transport)?;
                    if n == 0 {
                        return Poll::Ready(Err(Failure::Transport));
                    }
                    if let Network::Request(a, g) = frame {
                        let result = s.lists.started_request(h, a, g);
                        s.observer.record(|| O::StartedRequest(h, a, g, result));
                        result.map_err(|_| Failure::Protocol)?;
                    }
                    cursor = next;
                    Poll::Ready(Ok((frame, bytes, n)))
                });
                // A wake supersedes an unsent frame, including a pending poll.
                let next = tokio::select! {
                    result = first => result,
                    r = wake.changed() => if r.is_ok() {continue} else {return Failure::Inactive},
                    r = presence.changed() => if r.is_ok() {continue} else {return Failure::Inactive},
                };
                let (frame, bytes, n) = match next {
                    Ok(sent) => sent,
                    Err(failure) => return failure,
                };
                // The frame may become stale after its first byte. It can
                // finish because the receiver judges it again on arrival.
                if send.write_all(&bytes[n..]).await.is_err() {
                    return Failure::Transport;
                }
                let Some(node) = weak.upgrade() else {
                    return Failure::Inactive;
                };
                let Ok(mut s) = node.state.lock() else {
                    return Failure::Inactive;
                };
                cursor.sent(&mut s, h, &frame);
            }
        };
        let paths = async {
            let mut routes = socket.routes();
            while let Some(route) = routes.next().await {
                let Some(node) = weak.upgrade() else { return };
                let Ok(mut s) = node.state.lock() else {
                    return;
                };
                if cancel.is_cancelled() {
                    return;
                }
                let before = s.store.observe_state(s.devices.route(h.peer));
                s.devices.set_route(h, route);
                s.store.finish_observation(before, s.devices.route(h.peer));
            }
            // Path telemetry ending cannot terminate a healthy Link.
            std::future::pending::<()>().await;
        };
        // Packets must not wait with this task for the node's lock.
        let one_way = weak.upgrade().and_then(|node| {
            let run = node.state.lock().unwrap().devices.keeper.run(h)?;
            let owners = (node.files.clone(), node.voice.lines.clone());
            let job = super::one_way::run(owners, h, run, socket.clone());
            Some(node.tasks.network(job))
        });
        let Some(one_way) = one_way else {
            return Failure::Inactive;
        };
        // NodeTasks has one executor thread: this polls accept before any
        // open task just spawned by Connected can run.
        stream::with_accept(&weak, h, socket, cancel, async {
            tokio::select! {
                r = reader => r,
                w = writer => w,
                () = paths => Failure::Transport,
                r = one_way => r.unwrap_or(Failure::Transport),
            }
        })
        .await
    }
}

impl State {
    fn answer(&self, trust: &Trust, h: Handle) -> Option<AnswerFrame> {
        let answer = self.lists.answer(&self.devices.keeper, trust, h);
        self.observer.record(|| O::Answer(h, &answer));
        answer
    }

    pub(super) fn wake_network(&self) {
        self.network_wake.send_replace(());
    }

    fn contact_changed(&mut self, peer: DeviceId) {
        self.refresh_lists(peer);
        self.pair_contact(peer);
        self.progress.send_replace(());
    }

    fn refresh_lists(&mut self, peer: DeviceId) {
        let read = self.store.sync().expect("sync store");
        let result = self.lists.refresh(&self.devices.keeper, read.trust(), peer);
        self.observer
            .record(|| O::Refresh(peer, &self.lists, result));
        if let Err(why) = result {
            tracing::error!(?why, ?peer, "cannot refresh offers");
        }
        self.wake_network();
    }

    pub(super) fn refresh_all(&mut self, change: Option<&Change>) {
        let mut peers = self.devices.keeper.routes();
        if let Some(Change::Roster { dropped, .. }) = change {
            peers.extend(dropped.iter().map(|&d| (d, false)));
        }
        for peer in peers.into_keys() {
            self.refresh_lists(peer);
        }
    }

    fn roster_input(&mut self, env: SignedEnvelope) -> Result<(), Failure> {
        self.authority(trust::Event::Roster(env), None)
            .map_err(|error| {
                if rejection(&error) == Reason::Protocol {
                    Failure::Protocol
                } else {
                    Failure::Transport
                }
            })?;
        Ok(())
    }

    fn network_input(&mut self, driver: &Driver, h: Handle, frame: Network) -> Result<(), Failure> {
        let keeper = &self.devices.keeper;
        self.observer.record(|| O::Input(h, &frame));
        match frame {
            Network::Link(Frame::Hello { .. }) => return Err(Failure::Protocol),
            Network::Link(p) => {
                if self.devices.report(driver, h, &p) {
                    self.contact_changed(h.peer);
                }
            }
            Network::Roster(env) => self.roster_input(env)?,
            Network::List(page) => {
                let result = self.lists.receive_page(keeper, h, page);
                self.observer
                    .record(|| O::ReceivePage(h, &self.lists, result));
                result.map_err(|_| Failure::Protocol)?;
            }
            Network::Request(a, g) => {
                let result = self.lists.requested(keeper, h, a, g);
                self.observer.record(|| O::Requested(h, a, g, result));
                result.map_err(|_| Failure::Protocol)?;
            }
            Network::Body(a, g, _) | Network::Witness(a, g, _) => {
                let trust = self.store.sync().expect("sync store");
                let reply = self.lists.reply(keeper, trust.trust(), h, frame);
                self.observer.record(|| O::Reply(h, &reply));
                if let Reply::Introduce(event) = reply.map_err(|_| Failure::Protocol)?
                    && let Err(error) = self.authority(*event, None)
                {
                    let why = rejection(&error);
                    self.lists.rejected(h, g, a, why);
                    if why == Reason::Local {
                        self.retry.fault();
                    }
                    self.observer.record(|| O::Rejected(h, g, a, why));
                }
            }
            Network::Want(a, g) => self.pair_notice(h.peer, a, Event::Want(h, g)),
        }
        self.wake_network();
        self.progress.send_replace(());
        Ok(())
    }
}

fn rejection(error: &anyhow::Error) -> Reason {
    if matches!(
        error.downcast_ref::<CommitError>(),
        Some(CommitError::Record(_))
    ) {
        Reason::Protocol
    } else {
        stream::local(error)
    }
}

#[derive(Clone, Copy, Default)]
struct Cursor {
    presence: Option<u64>,
    offered: Option<Head>,
    after: Option<AudienceId>,
    class: usize,
}

impl Cursor {
    fn next(&mut self, s: &mut State, h: Handle) -> Result<Option<Network>, Failure> {
        let k = &s.devices.keeper;
        if self.presence != Some(k.presence_number()) {
            return k
                .presence()
                .map(Network::Link)
                .map(Some)
                .ok_or(Failure::Inactive);
        }
        let read = s.store.sync().expect("sync store");
        let trust = read.trust();
        if !k.agreed(h) {
            if k.offer_roster(h) && self.offered != Head::current(trust) {
                self.offered = Head::current(trust);
                let raw = s
                    .store
                    .load_latest_roster()
                    .map_err(|_| Failure::Transport)?
                    .ok_or(Failure::Transport)?;
                let env = SignedEnvelope::from_bytes(&raw).map_err(|_| Failure::Transport)?;
                return Ok(Some(Network::Roster(env)));
            }
            return Ok(None);
        }
        for offset in 0..4 {
            let class = (self.class + offset) % 4;
            let frame = match class {
                0 => {
                    let page = s.lists.page(h);
                    s.observer.record(|| O::Page(h, &page));
                    page.map(Network::List)
                }
                1 => {
                    let request = s.lists.request(k, trust, h);
                    s.observer.record(|| O::Request(h, &request));
                    request
                }
                2 => match s.answer(trust, h) {
                    None => None,
                    Some(AnswerFrame::Body(a, g, dm)) => Some(Network::Body(
                        a,
                        g,
                        dm.to_bytes().map_err(|_| Failure::Transport)?,
                    )),
                    Some(AnswerFrame::Witness(a, g, id)) => {
                        let env = match read.verified(a, id) {
                            Ok(Some(env)) => env,
                            Ok(None) => {
                                tracing::error!(?a, ?id, "missing saved witness");
                                continue;
                            }
                            Err(error) => {
                                let report = error
                                    .downcast::<Damaged>()
                                    .map_err(|_| Failure::Transport)?;
                                s.apply(Action::Damage(report))
                                    .map_err(|_| Failure::Transport)?;
                                // No byte was sent. Refresh changed the offer
                                // or selected a new witness; pick again.
                                s.wake_network();
                                return Ok(None);
                            }
                        };
                        Some(Network::Witness(a, g, env.as_bytes().to_vec()))
                    }
                },
                _ => s.next_want(h, self.after),
            };
            if frame.is_some() {
                self.class = (class + 1) % 4;
                return Ok(frame);
            }
        }
        Ok(None)
    }

    fn sent(&mut self, s: &mut State, h: Handle, frame: &Network) {
        match frame {
            Network::Link(Frame::Presence { number, .. }) => self.presence = Some(*number),
            Network::List(page) => {
                s.lists.sent_page(h, page);
                s.observer.record(|| O::SentPage(h, page));
            }
            Network::Body(..) | Network::Witness(..) => {
                s.lists.sent_answer(h, frame);
                s.observer.record(|| O::SentAnswer(h, frame));
            }
            Network::Want(a, g) => {
                s.pair_notice(h.peer, *a, Event::Sent(h, *g));
                self.after = Some(*a);
            }
            Network::Link(_) | Network::Roster(_) | Network::Request(..) => {}
        }
    }
}
