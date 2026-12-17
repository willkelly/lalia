//! Shared watch room projection and one ordered, ephemeral stream per pair.
//! The paired host orders changes; the guest replays exactly those inputs at
//! the host's samples. Neither side accepts a replacement snapshot or a
//! claimed actor.

use lalia_core::{
    Peer,
    route::Boot,
    watch::{
        Anchor, Command, Input, Session, Snapshot, State, Status, Viewer, WatchError, actors,
        peer_label,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// Milliseconds cross JSON into both native Dart and Javascript clients.
const MAX_EXACT: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    InvalidCommand,
    Unsupported,
    Disconnected,
    Busy,
    RoomActive,
    NoSession,
    StaleRevision,
    StaleRequest,
    StaleResponse,
    #[serde(untagged)]
    Core(WatchError),
}

impl From<WatchError> for Error {
    fn from(value: WatchError) -> Self {
        Self::Core(value)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Value::String(code) = json!(self) else {
            return Err(std::fmt::Error);
        };
        f.write_str(&code)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Media {
    pub chat: String,
    pub media_id: String,
    pub title: String,
    pub duration_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Host(Media),
    PauseForMe {
        position_ms: u64,
    },
    Rejoin {},
    Dismiss {},
    Reopen {},
    Escape {},
    Abandon {},
    Retry {},
    Ready {
        target: String,
    },
    Resume {},
    Solo {},
    Rehost {},
    NextInvitation {},
    #[serde(untagged)]
    Group(Command),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Offer {
        session: String,
        media: Media,
        position_ms: u64,
        rate_milli: u32,
        host_ms: u64,
    },
    Push {
        input: Input,
        host_ms: u64,
        delay_ms: u64,
    },
    Apply(Input),
    #[serde(skip)]
    Unsupported,
}

type Reply = Result<Option<u64>, Error>;

#[derive(Serialize, Deserialize)]
#[serde(remote = "Reply", rename_all = "snake_case")]
enum WireResult {
    #[serde(alias = "Ok")]
    Ok(Option<u64>),
    #[serde(alias = "Err")]
    Err(#[serde(deserialize_with = "refusal")] Error),
}

fn refusal<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Error, D::Error> {
    let code = String::deserialize(d)?;
    Ok(Error::deserialize(Value::String(code)).unwrap_or(Error::Unsupported))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Message {
    Request {
        id: u64,
        request: Request,
    },
    /// Host time is returned only for an accepted guest input.
    Reply {
        id: u64,
        #[serde(serialize_with = "WireResult::serialize")]
        result: Reply,
    },
}

// A newer peer can send an unknown operation. Refuse it under its own ID.
#[derive(Deserialize)]
struct RequestEnvelope {
    id: u64,
    #[serde(default)]
    request: Value,
}

#[derive(Deserialize)]
struct ReplyEnvelope {
    id: u64,
    // An undecodable result is not evidence that the peer refused.
    #[serde(deserialize_with = "WireResult::deserialize")]
    result: Reply,
}

// Allow metadata alongside the tag, but never interpret a second tag
// (even a duplicate or null) as metadata.
struct Envelope;

impl<'de> serde::de::Visitor<'de> for Envelope {
    type Value = Message;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("exactly one watch request or reply")
    }

    fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Message, M::Error> {
        use serde::de::Error as _;
        let mut message = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "request" | "reply" if message.is_some() => {
                    return Err(M::Error::custom("multiple watch messages"));
                }
                "request" => {
                    let RequestEnvelope { id, request } = map.next_value()?;
                    message = Some(Message::Request {
                        id,
                        request: serde_json::from_value(request).unwrap_or(Request::Unsupported),
                    });
                }
                "reply" => {
                    let ReplyEnvelope { id, result } = map.next_value()?;
                    message = Some(Message::Reply { id, result });
                }
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        message.ok_or_else(|| M::Error::custom("missing watch message"))
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Envelope)
    }
}

pub enum Event<'a> {
    Line(&'a [u8], bool),
    Received(Message),
    Disconnected,
}

/// A newly installed stream is neither usable nor safe to replace via retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamState {
    Offline,
    Negotiating,
    Ready,
}

impl From<bool> for StreamState {
    fn from(online: bool) -> Self {
        if online { Self::Ready } else { Self::Offline }
    }
}

#[derive(Debug, Default)]
pub struct Effects {
    pub seq: Option<u64>,
    pub error: Option<Error>,
    /// Unsolicited outcome of a transport probe, not a command refusal.
    pub retry_notice: bool,
    pub send: Option<Message>,
    pub reset: Option<Reset>,
    /// Service the wire only; no change to publish to the local client.
    pub silent: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reset {
    /// Drop the watch stream and complete this earlier seq as disconnected.
    Escape { interrupted: Option<u64> },
    /// Discard an unfinished preface without replacing the route.
    Abandon,
    /// The other player may have applied a change we cannot replay.
    InvalidReply,
    /// Explicit local request for fresh watch streams on the current route.
    Retry,
}

struct Pending {
    id: u64,
    seq: Option<u64>,
    sent_ms: u64,
    change: Change,
}

enum Change {
    Offer(Option<Box<Room>>),
    // The host orders a push before any crossing guest input. A rejection
    // restores the prior group state without undoing private player actions.
    Push(Box<Session>),
    Apply(Input),
}

struct Room {
    chat: String,
    session: Session,
    viewer: Viewer,
    anchor: Anchor,
    min_rtt: Option<u64>,
    target_epoch: u64,
    dismissed: bool,
    left: bool,
    peer_escaped: bool,
    peer_wants_to_host: bool,
}

impl Room {
    fn new(
        pair: &Peer,
        id: &str,
        host: &str,
        media: &Media,
        host_ms: u64,
        now: u64,
    ) -> Result<Self, Error> {
        if media.duration_ms > MAX_EXACT
            || host_ms > MAX_EXACT
            || media.media_id.len() > 1024
            || media.title.len() > 1024
            || id.len() > 128
        {
            return Err(WatchError::InvalidSession.into());
        }
        let session = Session::new(
            id,
            host,
            &media.media_id,
            &media.title,
            media.duration_ms,
            host_ms,
        )?
        .paired(pair, &media.chat)?;
        Ok(Self::from_session(media.chat.clone(), session, now))
    }

    fn from_session(chat: String, session: Session, now: u64) -> Self {
        Self {
            chat,
            viewer: Viewer::default(),
            anchor: Anchor {
                peer_ms: session.snapshot().playback.as_of_ms,
                local_ms: now,
            },
            session,
            min_rtt: None,
            target_epoch: 0,
            dismissed: false,
            left: false,
            peer_escaped: false,
            peer_wants_to_host: false,
        }
    }

    fn target(&self, local: &str) -> Option<String> {
        player_target(self.session.snapshot(), local, self.target_epoch)
    }

    fn offer(&self) -> Request {
        let s = self.session.snapshot();
        Request::Offer {
            session: s.session.clone(),
            media: Media {
                chat: self.chat.clone(),
                media_id: s.media_id.clone(),
                title: s.title.clone(),
                duration_ms: s.duration_ms,
            },
            position_ms: s.playback.position_ms,
            rate_milli: s.playback.rate_milli,
            host_ms: s.playback.as_of_ms,
        }
    }

    fn interrupt(&mut self, now: u64) -> Result<(), WatchError> {
        self.peer_wants_to_host = false;
        let s = self.session.snapshot();
        if let Some(host) = s.members.get(&s.host) {
            let at = self.anchor.peer_at(now)?.max(s.playback.as_of_ms);
            self.session
                .disconnect(&s.host.clone(), &s.session.clone(), host.instance, at)?;
        }
        Ok(())
    }

    fn apply(&mut self, actor: &str, input: Input, host_ms: u64) -> Result<(), Error> {
        let s = self.session.snapshot();
        if input.session != s.session {
            return Err(WatchError::WrongSession.into());
        }
        // A skipped revision would make deterministic replay unsafe.
        if input.seen != s.revision {
            return Err(Error::StaleRevision);
        }
        if !self.session.step(actor, input, host_ms)? {
            return Err(Error::StaleRequest);
        }
        Ok(())
    }

    fn replay(
        &mut self,
        actor: &str,
        input: Input,
        host_ms: u64,
        delay: Option<u64>,
        now: u64,
    ) -> Result<(), Error> {
        let peer_ms = match delay {
            Some(delay) => host_ms.checked_add(delay),
            // A queued push or high-latency reply is a lower bound, not a
            // better estimate of the current time on the host.
            None => Some(self.anchor.peer_at(now)?.max(host_ms)),
        }
        .filter(|t| *t <= MAX_EXACT)
        .ok_or(WatchError::Clock)?;
        self.apply(actor, input, host_ms)?;
        self.anchor = Anchor {
            peer_ms,
            local_ms: now,
        };
        Ok(())
    }
}

pub struct Coordinator {
    pair: Peer,
    boot: u128,
    room: Option<Room>,
    pending: Option<Pending>,
    sent: u64,
    received: u64,
    stream: StreamState,
}

impl Coordinator {
    /// Supply the configured pair and the driver's fresh process nonce.
    pub fn new(pair: Peer, boot: Boot) -> Self {
        Self {
            pair,
            boot: u128::from_be_bytes(boot),
            room: None,
            pending: None,
            sent: 0,
            received: 0,
            stream: StreamState::Offline,
        }
    }

    /// All clocks, identities and inputs come from the caller. The only
    /// transport work is sending messages in order or resetting the stream.
    pub fn step(&mut self, event: Event<'_>, now: u64) -> Option<Effects> {
        Some(match event {
            Event::Line(bytes, online) => return self.line(bytes, online, now),
            Event::Received(message) => self.receive(message, now),
            Event::Disconnected => self.disconnect(now),
        })
    }

    /// Call on loss or replacement of the current connection. Never retry.
    pub fn disconnect(&mut self, now: u64) -> Effects {
        self.stream = StreamState::Offline;
        self.received = 0;
        let pending = self.pending.take();
        let error = self
            .room
            .as_mut()
            .and_then(|room| room.interrupt(now).err());
        if error.is_some() {
            self.room = None;
        }
        Effects {
            error: error
                .map(Error::Core)
                .or_else(|| pending.as_ref().map(|_| Error::Disconnected)),
            seq: pending.and_then(|p| p.seq),
            ..Effects::default()
        }
    }

    /// An explicit stop code is advisory: preserve the same local recovery
    /// options as on transport loss. Never relabel an earlier interruption.
    pub fn peer_escaped(&mut self, now: u64) -> Effects {
        if let Some(room) = &mut self.room
            && matches!(room.session.snapshot().state, State::Active { .. })
        {
            room.peer_escaped = true;
        }
        self.disconnect(now)
    }

    /// None routes an unrelated line to the regular driver. A networked
    /// command's seq is completed by receive or disconnect, not by enqueue.
    pub fn line(
        &mut self,
        line: &[u8],
        stream: impl Into<StreamState>,
        now: u64,
    ) -> Option<Effects> {
        let value: Value = serde_json::from_slice(line).ok()?;
        if value["op"] != "watch" {
            return None;
        }
        self.stream = stream.into();
        let seq = value["seq"].as_u64();
        let result = if seq.is_none() && !value["seq"].is_null() {
            Err(Error::InvalidCommand)
        } else {
            self.command(value, seq, now)
        };
        Some(result.unwrap_or_else(|error| Effects {
            seq,
            error: Some(error),
            ..Effects::default()
        }))
    }

    fn command(&mut self, mut value: Value, seq: Option<u64>, now: u64) -> Result<Effects, Error> {
        if !value["action"].is_object() {
            return Err(Error::InvalidCommand);
        }
        let action: Action =
            serde_json::from_value(value["action"].take()).map_err(|_| Error::InvalidCommand)?;
        let done = Effects {
            seq,
            ..Effects::default()
        };
        if matches!(action, Action::Abandon {}) {
            if self.stream != StreamState::Negotiating || self.pending.is_some() {
                return Err(Error::Busy);
            }
            self.stream = StreamState::Offline;
            return Ok(Effects {
                reset: Some(Reset::Abandon),
                ..done
            });
        }
        if matches!(action, Action::Retry {}) {
            if !self.can_retry(self.stream) {
                return Err(Error::Busy);
            }
            return Ok(Effects {
                reset: Some(Reset::Retry),
                ..done
            });
        }
        let (local, _) = actors(&self.pair);
        let network = matches!(
            action,
            Action::Host(_) | Action::Resume {} | Action::Group(_)
        );
        if network && self.stream != StreamState::Ready {
            return Err(Error::Disconnected);
        }
        if self.pending.is_some() && (network || matches!(action, Action::Dismiss {})) {
            return Err(Error::Busy);
        }
        let id = self.sent.checked_add(1).ok_or(WatchError::Exhausted)?;
        let session = || format!("{:032x}-{id}", self.boot);
        let change;
        let request = if let Action::Host(media) = action {
            self.available()?;
            let room = Room::new(&self.pair, &session(), local, &media, now, now)?;
            let offer = room.offer();
            change = Change::Offer(self.room.replace(room).map(Box::new));
            offer
        } else {
            let room = self
                .room
                .as_mut()
                .filter(|r| !r.dismissed || matches!(action, Action::Reopen {} | Action::Escape {}))
                .ok_or(Error::NoSession)?;
            let s = room.session.snapshot();
            if value["session"] != s.session {
                return Err(WatchError::WrongSession.into());
            }
            if network && value["revision"].as_u64() != Some(s.revision) {
                return Err(Error::StaleRevision);
            }
            match action {
                Action::Escape {} => {
                    if self.pending.is_none()
                        && !matches!(s.state, State::Active { .. })
                        && room.anchor.playback_at(s, now).is_ok()
                    {
                        return Err(Error::StaleRequest);
                    }
                    self.room = None;
                    let interrupted = self.disconnect(now).seq;
                    return Ok(Effects {
                        reset: Some(Reset::Escape { interrupted }),
                        ..done
                    });
                }
                Action::Reopen {} => {
                    if !room.dismissed || room.viewer.status(s, local) != Status::Preview {
                        return Err(Error::StaleRequest);
                    }
                    room.dismissed = false;
                    return Ok(done);
                }
                Action::Dismiss {} => {
                    if s.members.contains_key(local) {
                        return Err(Error::RoomActive);
                    }
                    // Keep consuming pushes for a hidden preview so the host
                    // can keep watching and eventually close the room.
                    room.dismissed = true;
                    return Ok(done);
                }
                Action::PauseForMe { position_ms } => {
                    let next = room
                        .target_epoch
                        .checked_add(1)
                        .ok_or(WatchError::Exhausted)?;
                    room.viewer.pause_for_me(s, local, position_ms)?;
                    room.target_epoch = next;
                    return Ok(done);
                }
                Action::Ready { target } => {
                    if room.target(local).as_ref() != Some(&target)
                        || !matches!(
                            room.viewer.status(s, local),
                            Status::Syncing | Status::InSync
                        )
                    {
                        return Err(Error::StaleRequest);
                    }
                    room.viewer.ready(s, local)?;
                    return Ok(done);
                }
                Action::Rejoin {} => {
                    if !s.members.contains_key(local) {
                        return Err(WatchError::NotJoined.into());
                    }
                    room.viewer.rejoin();
                    return Ok(done);
                }
                Action::Resume {} => {
                    let resumed = room.session.resume(local, &session(), now)?;
                    let next = Room::from_session(room.chat.clone(), resumed, now);
                    change = Change::Offer(Some(Box::new(std::mem::replace(room, next))));
                    room.offer()
                }
                Action::Group(command) => {
                    if s.state == State::Interrupted {
                        return Err(WatchError::Interrupted.into());
                    }
                    let input = s.input(local, command);
                    if s.host == local {
                        change = Change::Push(Box::new(room.session.clone()));
                        room.apply(local, input.clone(), now)?;
                        Request::Push {
                            input,
                            host_ms: now,
                            delay_ms: room.min_rtt.unwrap_or_default() / 2,
                        }
                    } else {
                        change = Change::Apply(input.clone());
                        Request::Apply(input)
                    }
                }
                Action::Solo {} | Action::Rehost {} | Action::NextInvitation {} => {
                    return Err(Error::Unsupported);
                }
                Action::Host(_) | Action::Retry {} | Action::Abandon {} => unreachable!(),
            }
        };
        self.sent = id;
        self.pending = Some(Pending {
            id,
            seq,
            sent_ms: now,
            change,
        });
        Ok(Effects {
            send: Some(Message::Request { id, request }),
            ..Effects::default()
        })
    }

    pub fn can_retry(&self, stream: StreamState) -> bool {
        stream == StreamState::Offline && self.pending.is_none()
    }

    fn available(&self) -> Result<(), Error> {
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        if self
            .room
            .as_ref()
            .is_some_and(|r| matches!(r.session.snapshot().state, State::Active { .. }))
        {
            return Err(Error::RoomActive);
        }
        Ok(())
    }

    /// Only dispatch messages from the current authenticated connection.
    pub fn receive(&mut self, message: Message, now: u64) -> Effects {
        self.stream = StreamState::Ready;
        match message {
            Message::Request { id, request } => {
                let result = if id <= self.received {
                    Err(Error::StaleRequest)
                } else {
                    self.received = id;
                    self.request(request, now)
                };
                // A valid offer refused because of a saved host room is a
                // notice, not a replacement. Publish once per interruption.
                let silent = match (&mut self.room, result) {
                    (Some(room), Err(Error::RoomActive))
                        if room.session.snapshot().state == State::Interrupted =>
                    {
                        std::mem::replace(&mut room.peer_wants_to_host, true)
                    }
                    (_, Err(_)) => true,
                    (Some(room), Ok(_)) => {
                        room.dismissed
                            && matches!(room.session.snapshot().state, State::Active { .. })
                    }
                    _ => false,
                };
                Effects {
                    silent,
                    send: Some(Message::Reply { id, result }),
                    ..Effects::default()
                }
            }
            Message::Reply { id, result } => {
                let Some(pending) = self.pending.take_if(|p| p.id == id) else {
                    return Effects {
                        error: Some(Error::StaleResponse),
                        silent: true,
                        ..Effects::default()
                    };
                };
                let seq = pending.seq;
                let accepted = result.is_ok();
                let error = self.reply(pending, result, now).err();
                // A refusal restores the previous agreed state. A success
                // we cannot apply leaves no agreed state to play from.
                let reset = (accepted && error.is_some()).then(|| {
                    self.disconnect(now);
                    Reset::InvalidReply
                });
                Effects {
                    seq,
                    error,
                    reset,
                    ..Effects::default()
                }
            }
        }
    }

    fn request(&mut self, request: Request, now: u64) -> Result<Option<u64>, Error> {
        let (local, peer) = actors(&self.pair);
        if matches!(request, Request::Unsupported) {
            return Err(Error::Unsupported);
        }
        if let Request::Offer {
            session,
            media,
            host_ms,
            position_ms,
            rate_milli,
        } = request
        {
            self.available()?;
            let mut room = Room::new(&self.pair, &session, peer, &media, host_ms, now)?;
            room.session.start_at(position_ms, rate_milli)?;
            // Only the local host can give up its saved resume point.
            if self.room.as_ref().is_some_and(|room| {
                let s = room.session.snapshot();
                !room.dismissed && s.state == State::Interrupted && s.host == local
            }) {
                return Err(Error::RoomActive);
            }
            self.room = Some(room);
            return Ok(None);
        }
        let room = self.room.as_mut().ok_or(Error::NoSession)?;
        let host = &room.session.snapshot().host;
        match request {
            Request::Apply(input) if host == local => {
                room.apply(peer, input, now)?;
                Ok(Some(now))
            }
            Request::Push {
                input,
                host_ms,
                delay_ms,
            } if host == peer => {
                let delay = room.min_rtt.is_none().then_some(delay_ms);
                room.replay(peer, input, host_ms, delay, now)?;
                Ok(None)
            }
            _ => Err(WatchError::NotHost.into()),
        }
    }

    fn reply(
        &mut self,
        p: Pending,
        result: Result<Option<u64>, Error>,
        now: u64,
    ) -> Result<(), Error> {
        let room = self.room.as_mut().ok_or(Error::NoSession)?;
        let rtt = now.checked_sub(p.sent_ms).ok_or(WatchError::Clock)?;
        let best = room.min_rtt.is_none_or(|old| rtt < old);
        match (p.change, result) {
            (Change::Apply(input), Ok(Some(host_ms))) => {
                let left = input.command == Command::Leave;
                room.replay(
                    actors(&self.pair).0,
                    input,
                    host_ms,
                    best.then_some(rtt / 2),
                    now,
                )?;
                room.left = left;
            }
            (Change::Offer(_) | Change::Push(_), Ok(None)) => {}
            (Change::Offer(before), result) => {
                self.room = before.map(|room| *room);
                return Err(result.err().unwrap_or(Error::StaleResponse));
            }
            (Change::Apply(_), result) => return Err(result.err().unwrap_or(Error::StaleResponse)),
            (Change::Push(before), result) => {
                room.session = *before;
                // The rejected playback revision may be allocated again.
                room.target_epoch = room
                    .target_epoch
                    .checked_add(1)
                    .ok_or(WatchError::Exhausted)?;
                room.viewer.invalidate_ready();
                return Err(result.err().unwrap_or(Error::StaleResponse));
            }
        }
        if best {
            room.min_rtt = Some(rtt);
        }
        Ok(())
    }

    /// Attach to any local snapshot. Projection is demand-driven.
    pub fn view(&self, now: u64) -> Result<Value, WatchError> {
        self.view_online(now, self.stream)
    }

    pub fn decorate(&self, snapshot: &mut Value, now: u64, stream: StreamState) {
        snapshot["watch_chats"] = self.pair.chat_ids().map(Value::from).collect();
        snapshot["watch_stream"] = json!(stream);
        snapshot["watch_available"] = (stream == StreamState::Ready).into();
        snapshot["watch_can_retry"] = self.can_retry(stream).into();
        snapshot["watch"] = self.client_view(now, stream);
    }

    /// Preserve the session needed for local escape even if its playback
    /// clock cannot be projected. Never publish a guessed player target.
    pub fn client_view(&self, now: u64, stream: StreamState) -> Value {
        self.view_online(now, stream).unwrap_or_else(|error| {
            let mut controls = vec!["escape"];
            controls.extend(stream_control(stream, self.pending.is_some()));
            json!({"error":error, "session":self.room.as_ref().map(|r| &r.session.snapshot().session),
                "online":stream == StreamState::Ready, "pending":self.pending.is_some(),
                "controls":controls})
        })
    }

    /// Use the driver's route state even if no watch traffic has occurred
    /// since reconnecting.
    pub fn view_online(
        &self,
        now: u64,
        stream: impl Into<StreamState>,
    ) -> Result<Value, WatchError> {
        let Some(room) = &self.room else {
            return Ok(Value::Null);
        };
        RoomView {
            snapshot: room.session.snapshot(),
            viewer: &room.viewer,
            anchor: room.anchor,
            local: actors(&self.pair).0,
            chat: &room.chat,
            target_epoch: room.target_epoch,
            dismissed: room.dismissed,
            left: room.left,
            pending: self.pending.is_some(),
            stream: stream.into(),
            pair: Some(&self.pair),
            peer_escaped: room.peer_escaped,
            peer_wants_to_host: room.peer_wants_to_host,
        }
        .render(now)
    }
}

fn stream_control(stream: StreamState, pending: bool) -> Option<&'static str> {
    if pending {
        return None;
    }
    match stream {
        StreamState::Offline => Some("retry"),
        StreamState::Negotiating => Some("abandon"),
        StreamState::Ready => None,
    }
}

/// A callback for an earlier seek, membership or local pause cannot mark
/// a newer playback target ready. The enclosing command binds the session.
pub fn player_target(snapshot: &Snapshot, local: &str, epoch: u64) -> Option<String> {
    let visit = snapshot.members.get(local)?.instance;
    Some(format!("{visit}:{}:{epoch}", snapshot.playback_revision))
}

/// A shared room snapshot and the local viewer's player and route state.
pub struct RoomView<'a> {
    pub snapshot: &'a Snapshot,
    pub viewer: &'a Viewer,
    pub anchor: Anchor,
    pub local: &'a str,
    pub chat: &'a str,
    pub target_epoch: u64,
    pub dismissed: bool,
    pub left: bool,
    pub pending: bool,
    pub stream: StreamState,
    /// Paired rooms have a single remote identity and stream recovery controls.
    pub pair: Option<&'a Peer>,
    pub peer_escaped: bool,
    pub peer_wants_to_host: bool,
}

impl RoomView<'_> {
    pub fn render(&self, now: u64) -> Result<Value, WatchError> {
        self.render_with_labels(now, str::to_owned)
    }

    /// Only the local directory supplies names. A host cannot relabel a
    /// guest or choose how two requesting devices are distinguished.
    pub fn render_with_labels(
        &self,
        now: u64,
        label: impl Fn(&str) -> String,
    ) -> Result<Value, WatchError> {
        let online = self.stream == StreamState::Ready;
        let s = self.snapshot;
        if self.dismissed {
            // A hidden live preview still occupies the one room slot. Keep
            // a stable way back without publishing each playback update.
            return Ok(if matches!(s.state, State::Active { .. }) {
                json!({"session":s.session, "chat":self.chat, "status":"dismissed",
                    "title":s.title, "host":s.host,
                    "online":online, "pending":false, "controls":["reopen","escape"]})
            } else {
                Value::Null
            });
        }
        let p = self.anchor.playback_at(s, now)?;
        let local = self.local;
        let peer = self.pair.map(|pair| actors(pair).1);
        let state = self.viewer.status(s, local);
        let (status, position) = match state {
            Status::Preview => ("preview", p.position_ms),
            Status::Syncing => ("syncing", p.position_ms),
            Status::InSync => ("in_sync", p.position_ms),
            Status::PausedHere(ms) => ("paused_here", ms),
            Status::Interrupted => ("interrupted", p.position_ms),
            Status::Ended => ("ended", p.position_ms),
        };
        let controller = match &s.state {
            State::Active { controller } => Some(controller),
            State::Ended | State::Interrupted => None,
        };
        let reason = match state {
            Status::Preview if self.left => Some("left"),
            Status::Ended => Some("host_left"),
            Status::Interrupted if self.peer_escaped => Some("peer_escaped"),
            Status::Interrupted => Some("disconnected"),
            _ => None,
        };
        let ended_at_end = p.position_ms == s.duration_ms;
        let requesting = s.members.get(local).is_some_and(|m| m.requesting);
        let request_count = s.members.values().filter(|m| m.requesting).count();
        let peer_requesting = request_count > usize::from(requesting);
        let members: Vec<_> = s
            .members
            .iter()
            .map(|(id, member)| {
                let me = id == local;
                let label = if me {
                    "You".to_owned()
                } else if let Some(pair) = self.pair {
                    peer_label(pair).to_owned()
                } else {
                    label(id)
                };
                json!({"id":id, "label":label, "me":me, "host":id == &s.host,
                   "requesting":member.requesting})
            })
            .collect();
        let network = online && !self.pending;
        let mut controls = Vec::new();
        match state {
            Status::Preview | Status::Interrupted | Status::Ended => {
                if network {
                    if state == Status::Preview {
                        controls.push("join");
                    } else {
                        if self.pair.is_some() && state == Status::Interrupted && s.host == local {
                            controls.push("resume");
                        }
                        controls.push("host");
                    }
                }
                if !self.pending {
                    controls.push("dismiss");
                }
            }
            Status::PausedHere(_) | Status::Syncing | Status::InSync => {
                if matches!(state, Status::PausedHere(_)) {
                    controls.push("rejoin");
                } else {
                    controls.push("pause_for_me");
                    if state == Status::Syncing {
                        controls.push("ready");
                    }
                }
                if network {
                    controls.push("leave");
                    if s.can_control(local) {
                        if !ended_at_end {
                            controls.push(if p.playing { "pause" } else { "play" });
                        }
                        controls.extend(["seek", "set_rate"]);
                        if peer_requesting {
                            controls.extend(["grant", "decline"]);
                        }
                        if s.host != local {
                            controls.push("release");
                        }
                    } else {
                        controls.push(if requesting { "cancel" } else { "request" });
                        if s.host == local {
                            controls.push("reclaim");
                        }
                    }
                }
            }
        }
        if self.pending || matches!(s.state, State::Active { .. }) {
            controls.push("escape");
        }
        if self.pair.is_some() {
            controls.extend(stream_control(self.stream, self.pending));
        }
        Ok(json!({
            "session": s.session, "revision": s.revision, "pending": self.pending,
            "online": online, "reason": reason, "ended_at_end": ended_at_end,
            "target": player_target(s, local, self.target_epoch), "as_of_ms": p.as_of_ms,
            "chat": self.chat, "media_id": s.media_id, "title": s.title, "duration_ms": s.duration_ms,
            "status": status, "controls": controls, "position_ms": position, "group_position_ms": p.position_ms,
            "play_from_ms": p.playing.then_some(s.playback.position_ms),
            "playing": p.playing, "rate_milli": p.rate_milli,
            "host": s.host, "peer": peer, "controller": controller, "can_control": s.can_control(local),
            "me": local, "members": members, "member_count": s.members.len(),
            "request_count": request_count,
            "requesting": requesting, "peer_requesting": peer_requesting,
            "peer_wants_to_host":self.peer_wants_to_host,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use std::collections::{BTreeSet, VecDeque};

    fn host() -> Value {
        json!({"op":"host","chat":"#dev","media_id":"opaque:α","title":"Alpine Light","duration_ms":1_690_000})
    }

    fn act(c: &mut Coordinator, action: Value, now: u64) -> Effects {
        let s = c.view(now).unwrap();
        let line = json!({"op":"watch","seq":42,"action":action,
                          "session":s["session"],"revision":s["revision"]});
        c.step(Event::Line(&serde_json::to_vec(&line).unwrap(), true), now)
            .unwrap()
    }

    fn wire(event: Effects) -> Message {
        assert_eq!(event.error, None);
        assert_eq!(event.seq, None);
        serde_json::from_slice(&serde_json::to_vec(&event.send.unwrap()).unwrap()).unwrap()
    }

    fn exchange(
        from: &mut Coordinator,
        to: &mut Coordinator,
        action: Value,
        sent: u64,
        there: u64,
        back: u64,
    ) {
        let reply = wire(to.receive(wire(act(from, action, sent)), there));
        let event = from.receive(reply, back);
        assert_eq!(event.seq, Some(42));
        assert_eq!(event.error, None);
        assert!(event.send.is_none());
    }

    fn pair() -> (Coordinator, Coordinator) {
        (
            Coordinator::new(Peer::new("a".into(), "b".into()), [1; 16]),
            Coordinator::new(Peer::new("b".into(), "a".into()), [2; 16]),
        )
    }

    #[hegel::test]
    fn advertised_chats_are_exactly_the_local_host_audience(tc: TestCase) {
        let ids = tc.draw(gs::vecs(gs::integers::<u16>()).min_size(1).max_size(12));
        let mut seen = BTreeSet::new();
        let chats: Vec<_> = ids
            .into_iter()
            .filter(|n| seen.insert(*n))
            .map(|n| crate::Chat {
                id: format!("room:{n}"),
                name: "Same label".into(),
                kind: if n % 2 == 0 {
                    crate::Kind::Dm
                } else {
                    crate::Kind::Channel
                },
            })
            .collect();
        let expected: Vec<_> = chats.iter().map(|chat| chat.id.clone()).collect();
        let peer = Peer::new("a".into(), "b".into()).with_chats(chats).unwrap();
        for id in expected
            .iter()
            .map(String::as_str)
            .chain(["#dev", "Same label"])
        {
            let mut viewer = Coordinator::new(peer.clone(), [1; 16]);
            let mut view = json!({});
            for stream in [
                StreamState::Offline,
                StreamState::Negotiating,
                StreamState::Ready,
            ] {
                viewer.decorate(&mut view, 0, stream);
                assert_eq!(view["watch_chats"], json!(expected));
            }
            let mut action = host();
            action["chat"] = json!(id);
            let result = act(&mut viewer, action, 1);
            if expected.iter().any(|chat| chat == id) {
                assert!(result.send.is_some());
                assert_eq!(result.error, None);
            } else {
                assert_eq!(result.error, Some(Error::Core(WatchError::NotAllowed)));
                assert!(result.send.is_none());
            }
        }
    }

    // Each endpoint has an independently scheduled FIFO mailbox. The model
    // tracks client obligations, not the coordinator's internal request IDs.
    struct Link {
        nodes: [Coordinator; 2],
        inbox: [VecDeque<Message>; 2],
        owed: [BTreeSet<u64>; 2],
    }

    impl Link {
        fn step(&mut self, side: usize, event: Event<'_>, now: u64) {
            let effect = self.nodes[side].step(event, now).unwrap();
            if let Some(seq) = effect.seq {
                assert!(
                    self.owed[side].remove(&seq),
                    "unexpected completion {side}:{seq}"
                );
            }
            if let Some(Reset::Escape { interrupted }) = effect.reset {
                if let Some(seq) = interrupted {
                    assert!(self.owed[side].remove(&seq));
                }
                self.inbox = Default::default();
                self.step(1 - side, Event::Disconnected, now);
            }
            if effect.send.is_some() {
                self.inbox[1 - side].push_back(wire(effect));
            }
            assert!(self.owed[side].len() <= 1);
        }

        fn command(&mut self, side: usize, now: u64, online: bool, action: Value) {
            let view = self.nodes[side].view_online(now, online).unwrap();
            let line = json!({"op":"watch","seq":now,"action":action,
                              "session":view["session"],"revision":view["revision"]});
            assert!(self.owed[side].insert(now));
            self.step(
                side,
                Event::Line(&serde_json::to_vec(&line).unwrap(), online),
                now,
            );
        }

        fn deliver(&mut self, side: usize, now: u64) {
            let message = self.inbox[side].pop_front().unwrap();
            self.step(side, Event::Received(message), now);
        }

        fn check_drained(&self, now: u64) {
            for side in [0, 1] {
                assert!(self.owed[side].is_empty());
                assert!(self.nodes[side].pending.is_none());
                assert_ne!(self.nodes[side].view(now).unwrap()["pending"], true);
            }
            // Interruptions may strand different saved positions, but a
            // live session must have identical authoritative state.
            let active = self.nodes.each_ref().map(|c| {
                c.room
                    .as_ref()
                    .map(|r| r.session.snapshot())
                    .filter(|s| matches!(s.state, State::Active { .. }))
            });
            assert_eq!(active[0], active[1]);
        }
    }

    #[hegel::test]
    fn interleaved_commands_and_disconnects_complete_every_seq_once(tc: TestCase) {
        let (a, b) = pair();
        let mut link = Link {
            nodes: [a, b],
            inbox: Default::default(),
            owed: Default::default(),
        };
        link.command(0, 0, true, host());
        let mut online = true;
        let end = tc.draw(gs::integers::<u64>().min_value(10).max_value(80));
        for now in 1..end {
            let side = usize::from(tc.draw(gs::booleans()));
            let event = tc.draw(gs::integers::<u8>().max_value(11));
            if event == 11 && online {
                for side in [0, 1] {
                    link.inbox[side].clear();
                    link.step(side, Event::Disconnected, now);
                }
                online = false;
            } else if !online && event < 8 {
                online = true;
            } else if event < 6 && !link.inbox[side].is_empty() {
                link.deliver(side, now);
            } else {
                let v = link.nodes[side].view_online(now, online).unwrap();
                let mut ops = v["controls"].as_array().cloned().unwrap_or_default();
                // Also issue conflicting, unauthorized and busy commands.
                if ops.is_empty() || event == 10 {
                    ops.extend([json!("host"), json!("play"), json!("join"), json!("leave")]);
                }
                let op = tc.draw(gs::sampled_from(ops));
                let action = match op.as_str().unwrap() {
                    "host" => host(),
                    "seek" | "pause_for_me" => json!({"op":op,"position_ms":now}),
                    "ready" => json!({"op":op,"target":v["target"]}),
                    "set_rate" => json!({"op":op,"rate_milli":1000+now}),
                    "grant" | "decline" => json!({"op":op,"member":v["peer"]}),
                    _ => json!({"op":op}),
                };
                link.command(side, now, online, action);
                if op == "escape" {
                    online = false;
                }
            }
            if link.inbox.iter().all(VecDeque::is_empty) {
                link.check_drained(now);
            }
        }
        // At most one response per queued request; no command retries.
        let bound = 2 * link.inbox.iter().map(VecDeque::len).sum::<usize>();
        for _ in 0..bound {
            let Some(side) = link.inbox.iter().position(|q| !q.is_empty()) else {
                break;
            };
            link.deliver(side, end);
        }
        assert!(link.inbox.iter().all(VecDeque::is_empty));
        link.check_drained(end);
    }

    #[test]
    fn wire_vectors_preserve_ids_across_extensions_and_unknown_commands() {
        let (mut a, mut b) = pair();
        let mut offer = json!({"request":{"id":1,"request":{"offer":{
            "session":"01010101010101010101010101010101-1",
            "media":{"chat":"#dev","media_id":"opaque:α","title":"Alpine Light","duration_ms":1690000},
            "position_ms":0,"rate_milli":1000,"host_ms":7
        }}}});
        assert_eq!(json!(wire(act(&mut a, host(), 7))), offer);
        offer["outer_extension"] = json!({"future":true});
        offer["request"]["extension"] = json!(1);
        let ack = wire(b.receive(serde_json::from_value(offer).unwrap(), 8));
        assert_eq!(json!(ack), json!({"reply":{"id":1,"result":{"ok":null}}}));
        let legacy = json!({"outer_extension":true,"reply":{"id":1,
            "result":{"Ok":null},"extension":{"future":1}}});
        assert_eq!(
            a.receive(serde_json::from_value(legacy).unwrap(), 9).error,
            None
        );
        let join = wire(act(&mut b, json!({"op":"join"}), 10));
        assert_eq!(
            json!(join),
            json!({"request":{"id":1,"request":{"apply":{
                "session":"01010101010101010101010101010101-1","instance":null,
                "seq":0,"grant":0,"seen":0,"command":{"op":"join"}
            }}}})
        );
        let accepted = wire(a.receive(join, 11));
        assert_eq!(
            json!(accepted),
            json!({"reply":{"id":1,"result":{"ok":11}}})
        );
        let mut extended = json!(accepted);
        extended["reply"]["future"] = json!([1, 2]);
        extended["extra"] = json!(null);
        let joined = b.receive(serde_json::from_value(extended).unwrap(), 12);
        assert_eq!(joined.seq, Some(42));
        assert_eq!(joined.error, None);
        assert_eq!(b.view(12).unwrap()["member_count"], 2);
        for body in [
            json!({"request":{"id":2,"request":{"future":{}}}}),
            json!({"request":{"id":3,"request":{"apply":{"command":{"op":"future"}}}}}),
            json!({"request":{"id":4}}),
        ] {
            let id = &body["request"]["id"];
            let reply = wire(a.receive(serde_json::from_value(body.clone()).unwrap(), 13));
            assert_eq!(
                json!(reply),
                json!({"reply":{"id":id,"result":{"err":"unsupported"}}})
            );
        }
        for (result, error) in [
            (json!({"Err":"not_host"}), Error::Core(WatchError::NotHost)),
            (json!({"err":"future"}), Error::Unsupported),
        ] {
            let reply = json!({"reply":{"id":1,"result":result}});
            let message = serde_json::from_value::<Message>(reply).unwrap();
            assert_eq!(
                json!(message),
                json!({"reply":{"id":1,"result":{"err":error}}})
            );
        }
        assert!(serde_json::from_value::<Message>(json!({"request":{}})).is_err());
        assert!(
            serde_json::from_value::<Message>(json!({"request":{"id":1},"reply":{"id":2}}))
                .is_err()
        );
        assert!(serde_json::from_value::<Message>(json!({"future":{"id":1}})).is_err());
        for invalid in [
            r#"{"reply":{"id":1}}"#,
            r#"{"reply":{"id":1,"result":{"unknown":42}}}"#,
            r#"{"reply":{"id":1,"result":{"ok":null,"ok":5}}}"#,
            r#"{"reply":{"id":1,"result":{"err":null}}}"#,
            r#"{"reply":{"id":1,"result":{"ok":"5"}}}"#,
            r#"{"reply":{"id":1},"reply":{"id":1}}"#,
            r#"{"request":null,"reply":{"id":1}}"#,
            r#"[{"id":1},null]"#,
        ] {
            assert!(
                serde_json::from_str::<Message>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn replicated_extensions_are_refused_without_mutating_the_room() {
        for path in [
            "/offer",
            "/offer/media",
            "/push",
            "/push/input",
            "/push/input/command",
            "/apply",
            "/apply/command",
        ] {
            let (mut a, mut b) = pair();
            let (from, to, action) = if path.starts_with("/offer") {
                (&mut a, &mut b, host())
            } else {
                exchange(&mut a, &mut b, host(), 0, 0, 0);
                if path.starts_with("/apply") {
                    (&mut b, &mut a, json!({"op":"join"}))
                } else {
                    (&mut a, &mut b, json!({"op":"play"}))
                }
            };
            let before = to.view(0).unwrap();
            let mut request = json!(wire(act(from, action, 0)));
            request["request"]["request"].pointer_mut(path).unwrap()["future"] = json!(1);
            let refused = to.receive(serde_json::from_value(request).unwrap(), 0);
            assert!(refused.silent);
            let completed = from.receive(wire(refused), 0);
            assert_eq!(completed.seq, Some(42));
            assert_eq!(completed.error, Some(Error::Unsupported));
            assert_eq!(to.view(0).unwrap(), before);
            assert_eq!(from.view(0).unwrap()["revision"], before["revision"]);
        }
    }

    #[test]
    fn display_controls_are_invalid_in_local_and_remote_titles() {
        let (mut a, mut b) = pair();
        for c in [
            '\n', '\x1b', '\u{85}', '\u{061c}', '\u{2028}', '\u{202e}', '\u{2066}', '\u{feff}',
        ] {
            let mut bad = host();
            bad["title"] = json!(format!("Film{c}name"));
            let invalid = Some(Error::Core(WatchError::InvalidSession));
            assert_eq!(act(&mut a, bad.clone(), 0).error, invalid);
            let mut offer = json!(wire(act(&mut a, host(), 0)));
            offer["request"]["request"]["offer"]["media"]["title"] = bad["title"].take();
            let reply = wire(b.receive(serde_json::from_value(offer).unwrap(), 0));
            assert_eq!(a.receive(reply, 0).error, invalid);
            assert!(b.view(0).unwrap().is_null());
        }
        let mut good = host();
        good["title"] = json!("جبل 🏔️ — 👩‍🚀");
        exchange(&mut a, &mut b, good.clone(), 0, 0, 0);
        assert_eq!(b.view(0).unwrap()["title"], good["title"]);
    }

    #[hegel::test]
    fn rejected_resume_preserves_the_interruption_and_next_offer(tc: TestCase) {
        let (mut a, mut b) = pair();
        let rate = tc.draw(gs::integers::<u32>().min_value(250).max_value(4000));
        let elapsed = tc.draw(gs::integers::<u64>().min_value(10).max_value(500_000));
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        exchange(
            &mut a,
            &mut b,
            json!({"op":"set_rate","rate_milli":rate}),
            0,
            0,
            0,
        );
        exchange(&mut a, &mut b, json!({"op":"play"}), 0, 0, 0);
        a.disconnect(elapsed);
        b.disconnect(elapsed);
        let saved = a.view_online(elapsed, true).unwrap();
        assert_eq!(saved["status"], "interrupted");
        let mut proposal = json!(wire(act(&mut a, json!({"op":"resume"}), elapsed)));
        let offer = &mut proposal["request"]["request"]["offer"];
        let rejected_id = offer["session"].clone();
        if tc.draw(gs::booleans()) {
            offer["future"] = json!(true);
        } else {
            offer["media"]["chat"] = json!("#denied");
        }
        let reply = wire(b.receive(serde_json::from_value(proposal).unwrap(), elapsed));
        let done = a.receive(reply, elapsed);
        assert!(done.error.is_some());
        assert_eq!(done.seq, Some(42));
        assert_eq!(a.view(elapsed).unwrap(), saved);
        exchange(
            &mut a,
            &mut b,
            json!({"op":"resume"}),
            elapsed,
            elapsed,
            elapsed,
        );
        let preview = b.view(elapsed).unwrap();
        assert_ne!(preview["session"], rejected_id);
        assert_eq!(preview["position_ms"], saved["position_ms"]);
        assert_eq!(preview["rate_milli"], rate);
        assert_eq!(preview["status"], "preview");
    }

    #[test]
    fn an_incoming_offer_cannot_discard_the_hosts_resume_point() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        exchange(&mut a, &mut b, json!({"op":"play"}), 0, 0, 0);
        a.disconnect(120);
        b.disconnect(120);
        let saved = a.view_online(120, true).unwrap();
        assert_eq!(saved["position_ms"], 120);
        let mut invalid = json!(wire(act(&mut b, host(), 120)));
        invalid["request"]["request"]["offer"]["media"]["chat"] = json!("#denied");
        let denied = a.receive(serde_json::from_value(invalid).unwrap(), 120);
        assert!(denied.silent);
        assert_eq!(
            b.receive(wire(denied), 120).error,
            Some(Error::Core(WatchError::NotAllowed))
        );
        assert_eq!(a.view(120).unwrap()["peer_wants_to_host"], false);
        let offer = wire(act(&mut b, host(), 121));
        let refused = a.receive(offer.clone(), 122);
        assert!(!refused.silent);
        assert_eq!(b.receive(wire(refused), 123).error, Some(Error::RoomActive));
        assert_eq!(b.view(123).unwrap()["controls"], json!(["host", "dismiss"]));
        assert_eq!(b.view(123).unwrap()["status"], "interrupted");
        assert_eq!(a.view(123).unwrap()["peer_wants_to_host"], true);
        assert_eq!(a.view(123).unwrap()["session"], saved["session"]);
        assert_eq!(a.view(123).unwrap()["position_ms"], 120);
        assert_eq!(a.view(123).unwrap()["controls"], saved["controls"]);
        let again = a.receive(wire(act(&mut b, host(), 123)), 123);
        assert!(again.silent);
        assert_eq!(b.receive(wire(again), 123).error, Some(Error::RoomActive));
        assert_eq!(act(&mut a, json!({"op":"dismiss"}), 124).error, None);
        assert!(matches!(
            wire(a.receive(offer, 125)),
            Message::Reply {
                result: Err(Error::StaleRequest),
                ..
            }
        ));
        assert!(a.view(125).unwrap().is_null());
        exchange(&mut b, &mut a, host(), 126, 127, 128);
        assert_eq!(a.view(128).unwrap()["status"], "preview");
        assert_eq!(a.view(128).unwrap()["peer_wants_to_host"], false);
    }

    #[hegel::test]
    fn hostile_success_shapes_and_replays_never_consume_another_command(tc: TestCase) {
        let sample = tc.draw(gs::integers::<u64>());
        let position = tc.draw(gs::integers::<u64>().min_value(1).max_value(1_690_000));
        for push in [true, false] {
            let (mut a, mut b) = pair();
            exchange(&mut a, &mut b, host(), 0, 0, 0);
            let (from, to, action, wrong) = if push {
                (
                    &mut a,
                    &mut b,
                    json!({"op":"seek","position_ms":position}),
                    json!(sample),
                )
            } else {
                (&mut b, &mut a, json!({"op":"join"}), Value::Null)
            };
            let before = from.view(1).unwrap();
            let sent = wire(act(from, action, 1));
            let request = json!(sent);
            // The peer actually committed it before returning a bad answer.
            assert!(matches!(
                wire(to.receive(sent, 1)),
                Message::Reply { result: Ok(_), .. }
            ));
            let provisional = from.view(1).unwrap();
            let bad: Message = serde_json::from_value(json!({"reply":{
                "id":request["request"]["id"],"extension":sample,"result":{"ok":wrong}
            }}))
            .unwrap();
            let done = from.receive(bad.clone(), 2);
            assert_eq!(done.seq, Some(42));
            assert_eq!(done.error, Some(Error::StaleResponse));
            assert_eq!(done.reset, Some(Reset::InvalidReply));
            let after = from.view(2).unwrap();
            assert_eq!(after["session"], before["session"]);
            assert_eq!(after["status"], "interrupted");
            assert_eq!(after["pending"], false);
            assert!(!after["playing"].as_bool().unwrap());
            assert!(to.disconnect(2).seq.is_none());
            assert_eq!(to.view(2).unwrap()["status"], "interrupted");
            assert_eq!(act(to, json!({"op":"dismiss"}), 2).error, None);
            assert!(from.disconnect(2).seq.is_none());
            let next = wire(act(from, host(), 3));
            assert_ne!(from.view(3).unwrap()["session"], provisional["session"]);
            let replay = from.receive(bad, 4);
            assert!(replay.silent && replay.seq.is_none());
            assert_eq!(from.view(4).unwrap()["pending"], true);
            let mut reply = json!(wire(to.receive(next, 5)));
            reply["reply"]["extension"] = json!(sample);
            let accepted = from.receive(serde_json::from_value(reply).unwrap(), 6);
            assert_eq!(accepted.seq, Some(42));
            assert_eq!(accepted.error, None);
            assert_eq!(from.view(6).unwrap()["revision"], 0);
        }
    }

    #[test]
    fn a_failed_projection_keeps_a_session_bound_local_exit() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 10, 10, 10);
        let pending = wire(act(&mut a, json!({"op":"leave"}), 11));
        for c in [&mut a, &mut b] {
            let view = c.client_view(9, StreamState::Ready);
            assert_eq!(view["error"], "clock");
            assert_eq!(view["controls"], json!(["escape"]));
            assert!(view["target"].is_null());
            let line = json!({"op":"watch","seq":43,"session":view["session"],
                              "action":{"op":"escape"}});
            let done = c
                .line(&serde_json::to_vec(&line).unwrap(), true, 9)
                .unwrap();
            assert_eq!(done.error, None);
            assert_eq!(
                done.reset,
                Some(Reset::Escape {
                    interrupted: (view["pending"] == true).then_some(42),
                })
            );
            assert!(c.view(9).unwrap().is_null());
        }
        assert!(b.receive(pending, 12).silent);
    }

    #[test]
    fn escape_completes_a_hung_host_leave_and_ignores_the_late_reply() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        let leave = wire(act(&mut a, json!({"op":"leave"}), 1));
        let ending = a.view(1).unwrap();
        assert_eq!(ending["controls"], json!(["escape"]));
        let escape = json!({"op":"watch","seq":43,"session":ending["session"],
                            "action":{"op":"escape"}});
        let done = a
            .line(&serde_json::to_vec(&escape).unwrap(), true, 2)
            .unwrap();
        assert_eq!(done.seq, Some(43));
        assert_eq!(
            done.reset,
            Some(Reset::Escape {
                interrupted: Some(42)
            })
        );
        assert!(done.error.is_none() && done.send.is_none());
        assert!(a.view(2).unwrap().is_null());
        let late = a.receive(wire(b.receive(leave, 3)), 4);
        assert!(late.silent && late.seq.is_none());
        assert!(a.disconnect(5).seq.is_none());
    }

    #[test]
    fn local_controls_follow_the_player_not_the_pending_group_revision() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        let before = a.view(0).unwrap();
        exchange(&mut b, &mut a, json!({"op":"join"}), 0, 0, 0);
        let pending = wire(act(&mut a, json!({"op":"play"}), 0));
        let local = |c: &mut Coordinator, action: Value| {
            let line = json!({"op":"watch","seq":43,"action":action,
                              "session":before["session"],"revision":before["revision"]});
            let event = c
                .line(&serde_json::to_vec(&line).unwrap(), false, 1)
                .unwrap();
            assert!(event.send.is_none());
            assert_eq!(event.seq, Some(43));
            event.error
        };
        let target = a.view(1).unwrap()["target"].clone();
        assert_eq!(
            local(&mut a, json!({"op":"pause_for_me","position_ms":7})),
            None
        );
        let paused = a.view(1).unwrap();
        assert_eq!(paused["position_ms"], 7);
        assert_eq!(paused["online"], false);
        assert_eq!(paused["controls"], json!(["rejoin", "escape"]));
        assert_eq!(local(&mut a, json!({"op":"rejoin"})), None);
        assert_eq!(
            local(&mut a, json!({"op":"ready","target":target})),
            Some(Error::StaleRequest)
        );
        let target = a.view(1).unwrap()["target"].clone();
        assert_eq!(local(&mut a, json!({"op":"ready","target":target})), None);
        let ready = a.view_online(1, true).unwrap();
        assert_eq!(ready["pending"], true);
        assert_eq!(ready["status"], "in_sync");
        assert_eq!(ready["controls"], json!(["pause_for_me", "escape"]));
        let ack = wire(b.receive(pending, 2));
        assert_eq!(a.receive(ack, 3).seq, Some(42));
        assert_eq!(a.view(3).unwrap()["status"], "in_sync");
        exchange(&mut a, &mut b, json!({"op":"leave"}), 3, 3, 3);
        exchange(&mut a, &mut b, host(), 3, 3, 3);
        let wrong = json!({"op":"watch","session":before["session"],
                           "action":{"op":"pause_for_me","position_ms":0}});
        assert_eq!(
            a.line(&serde_json::to_vec(&wrong).unwrap(), true, 4)
                .unwrap()
                .error,
            Some(Error::Core(WatchError::WrongSession))
        );
    }

    #[test]
    fn dismissed_previews_keep_consuming_pushes_and_terminal_views_close_offline() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        assert_eq!(act(&mut a, host(), 0).error, Some(Error::RoomActive));
        assert_eq!(
            act(&mut a, json!({"op":"dismiss"}), 0).error,
            Some(Error::RoomActive)
        );
        let hidden = act(&mut b, json!({"op":"dismiss"}), 0);
        assert!(hidden.send.is_none() && hidden.error.is_none());
        exchange(&mut a, &mut b, json!({"op":"play"}), 0, 0, 0);
        let stub = b.view(0).unwrap();
        assert_eq!(stub["status"], "dismissed");
        assert_eq!(stub["controls"], json!(["reopen", "escape"]));
        assert_eq!(stub["title"], "Alpine Light");
        assert_eq!(stub["host"], "a");
        assert!(stub["position_ms"].is_null());
        assert_eq!(act(&mut b, host(), 0).error, Some(Error::RoomActive));
        let reopen = act(&mut b, json!({"op":"reopen"}), 0);
        assert!(reopen.send.is_none() && reopen.error.is_none());
        let preview = b.view(0).unwrap();
        assert_eq!(preview["status"], "preview");
        assert!(preview["reason"].is_null());
        assert_eq!(preview["playing"], true);
        assert_eq!(preview["member_count"], 1);
        exchange(&mut b, &mut a, json!({"op":"join"}), 0, 0, 0);
        exchange(&mut b, &mut a, json!({"op":"leave"}), 0, 0, 0);
        assert_eq!(b.view(0).unwrap()["reason"], "left");
        assert_eq!(act(&mut b, json!({"op":"dismiss"}), 0).error, None);
        assert_eq!(act(&mut b, json!({"op":"reopen"}), 0).error, None);
        assert_eq!(b.view(0).unwrap()["reason"], "left");
        assert_eq!(act(&mut b, json!({"op":"dismiss"}), 0).error, None);
        exchange(&mut a, &mut b, json!({"op":"leave"}), 1, 1, 1);
        assert!(b.view(1).unwrap().is_null());
        assert_eq!(a.view(1).unwrap()["reason"], "host_left");
        assert_eq!(act(&mut a, json!({"op":"dismiss"}), 1).error, None);
        assert!(a.view(1).unwrap().is_null());
        exchange(&mut a, &mut b, host(), 2, 2, 2);
        assert_eq!(b.view(2).unwrap()["status"], "preview");
        a.disconnect(3);
        let offline = a.view(3).unwrap();
        assert_eq!(offline["reason"], "disconnected");
        assert_eq!(offline["controls"], json!(["dismiss", "retry"]));
        assert_eq!(
            a.view_online(3, StreamState::Negotiating).unwrap()["controls"],
            json!(["dismiss", "abandon"])
        );
        assert_eq!(
            a.view_online(3, true).unwrap()["controls"],
            json!(["resume", "host", "dismiss"])
        );
        let mut line = json!({"op":"watch","session":offline["session"],"revision":offline["revision"],
                              "action":{"op":"resume"}});
        assert_eq!(
            a.line(&serde_json::to_vec(&line).unwrap(), false, 3)
                .unwrap()
                .error,
            Some(Error::Disconnected)
        );
        line["action"]["op"] = json!("dismiss");
        assert_eq!(
            a.line(&serde_json::to_vec(&line).unwrap(), false, 3)
                .unwrap()
                .error,
            None
        );
        assert!(a.view(3).unwrap().is_null());
    }

    #[test]
    fn unsupported_push_rolls_back_without_recycling_ready_or_losing_private_pause() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        let mut push = json!(wire(act(&mut a, json!({"op":"seek","position_ms":50}), 1)));
        assert_eq!(
            push,
            json!({"request":{"id":2,"request":{"push":{
                "input":{"session":"01010101010101010101010101010101-1","instance":0,
                         "seq":1,"grant":0,"seen":0,"command":{"op":"seek","position_ms":50}},
                "host_ms":1,"delay_ms":0
            }}}})
        );
        let stale = json!({"op":"ready","target":a.view(1).unwrap()["target"]});
        assert_eq!(
            act(&mut a, json!({"op":"pause_for_me","position_ms":10}), 1).error,
            None
        );
        push["request"]["request"]["push"]["input"]["command"]["op"] = json!("future");
        let rejected = wire(b.receive(serde_json::from_value(push).unwrap(), 2));
        let completed = a.receive(rejected, 3);
        assert_eq!(completed.seq, Some(42));
        assert_eq!(completed.error, Some(Error::Unsupported));
        let paused = a.view(3).unwrap();
        assert_eq!(paused["revision"], b.view(3).unwrap()["revision"]);
        assert_eq!(paused["position_ms"], 10);
        assert_eq!(paused["group_position_ms"], 0);
        assert_eq!(act(&mut a, json!({"op":"rejoin"}), 3).error, None);
        exchange(
            &mut a,
            &mut b,
            json!({"op":"seek","position_ms":70}),
            4,
            4,
            4,
        );
        assert_eq!(act(&mut a, stale, 4).error, Some(Error::StaleRequest));
        assert_eq!(b.view(4).unwrap()["position_ms"], 70);
    }

    #[test]
    fn queued_replies_do_not_spoil_a_better_round_trip() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 1001, 2);
        assert!(b.view(1001).unwrap()["play_from_ms"].is_null());
        exchange(&mut a, &mut b, json!({"op":"play"}), 10, 1011, 100);
        assert_eq!(a.view(100).unwrap()["play_from_ms"], 0);
        exchange(
            &mut a,
            &mut b,
            json!({"op":"seek","position_ms":10}),
            100,
            1101,
            102,
        );
        assert_eq!(b.view(1102).unwrap()["position_ms"], 12);
        assert_eq!(b.view(1102).unwrap()["play_from_ms"], 10);
        exchange(&mut b, &mut a, json!({"op":"join"}), 1110, 111, 1112);
        exchange(&mut b, &mut a, json!({"op":"request"}), 1120, 121, 1200);
        assert_eq!(
            b.view(1200).unwrap()["position_ms"],
            a.view(200).unwrap()["position_ms"]
        );
    }

    #[hegel::test]
    fn cinema_with_disjoint_clocks_and_symmetric_latency(tc: TestCase) {
        let (mut a, mut b) = pair();
        let offset = tc.draw(
            gs::integers::<u64>()
                .min_value(1_000_000_000)
                .max_value(1_000_000_000_000),
        );
        let (h, g) = if tc.draw(gs::booleans()) {
            (0, offset)
        } else {
            (offset, 0)
        };
        let delay = tc.draw(gs::integers::<u64>().min_value(1).max_value(50));
        let rate = tc.draw(gs::integers::<u32>().min_value(250).max_value(4000));
        exchange(&mut a, &mut b, host(), h, g + delay, h + 2 * delay);
        let preview = b.view(g + 100).unwrap();
        assert_eq!(preview["member_count"], 1);
        assert_eq!(preview["status"], "preview");
        assert_eq!(preview["controls"], json!(["join", "dismiss", "escape"]));
        assert_eq!(preview["media_id"], "opaque:α");
        assert_eq!(preview["title"], "Alpine Light");
        exchange(
            &mut a,
            &mut b,
            json!({"op":"set_rate","rate_milli":rate}),
            h + 100,
            g + 100 + delay,
            h + 100 + 2 * delay,
        );
        exchange(
            &mut a,
            &mut b,
            json!({"op":"play"}),
            h + 200,
            g + 200 + delay,
            h + 200 + 2 * delay,
        );
        assert_eq!(b.view(g + 300).unwrap()["position_ms"], rate / 10);
        let join = wire(act(&mut b, json!({"op":"join"}), g + 300));
        let d = tc.draw(gs::integers::<u64>().min_value(1).max_value(50));
        let reply = wire(a.receive(join, h + 300 + d));
        assert_eq!(b.view(g + 300 + d).unwrap()["status"], "preview");
        assert_eq!(b.receive(reply, g + 300 + 2 * d).error, None);
        let joined = b.view(g + 1200).unwrap();
        assert_eq!(joined["position_ms"], rate);
        assert_eq!(joined["member_count"], 2);
        assert_eq!(joined["status"], "syncing");
        let pause = act(
            &mut b,
            json!({"op":"pause_for_me","position_ms":rate-1}),
            g + 1200,
        );
        assert!(pause.send.is_none() && pause.error.is_none());
        exchange(
            &mut a,
            &mut b,
            json!({"op":"seek","position_ms":768000}),
            h + 1300,
            g + 1300 + delay,
            h + 1300 + 2 * delay,
        );
        let paused = b.view(g + 2300).unwrap();
        assert_eq!(paused["status"], "paused_here");
        assert_eq!(paused["position_ms"], rate - 1);
        assert_eq!(paused["group_position_ms"], 768000 + rate);
        let rejoin = act(&mut b, json!({"op":"rejoin"}), g + 2300);
        assert!(rejoin.send.is_none() && rejoin.error.is_none());
        let view = b.view(g + 2300).unwrap();
        assert_eq!(view["status"], "syncing");
        assert_eq!(
            view["position_ms"],
            a.view(h + 2300).unwrap()["position_ms"]
        );
        exchange(
            &mut b,
            &mut a,
            json!({"op":"leave"}),
            g + 2400,
            h + 2400 + d,
            g + 2400 + 2 * d,
        );
        assert_eq!(b.view(g + 2500).unwrap()["status"], "preview");
        exchange(
            &mut a,
            &mut b,
            json!({"op":"leave"}),
            h + 2500,
            g + 2500 + delay,
            h + 2500 + 2 * delay,
        );
        assert_eq!(b.view(g + 2600).unwrap()["status"], "ended");
    }

    fn general_view(session: &Session, local: &str, stream: StreamState) -> Value {
        RoomView {
            snapshot: session.snapshot(),
            viewer: &Viewer::default(),
            anchor: Anchor {
                peer_ms: 0,
                local_ms: 0,
            },
            local,
            chat: "general",
            target_epoch: 7,
            dismissed: false,
            left: false,
            pending: false,
            stream,
            pair: None,
            peer_escaped: false,
            peer_wants_to_host: false,
        }
        .render(0)
        .unwrap()
    }

    #[test]
    fn general_control_requests_distinguish_me_from_all_other_members() {
        let mut session = Session::new("s", "a", "media", "Film", 100, 0).unwrap();
        let b = "b1234567-full";
        let c = "c123456α-full";
        for actor in [b, c] {
            for command in [Command::Join, Command::Request] {
                let input = session.snapshot().input(actor, command);
                assert!(session.step(actor, input, 0).unwrap());
            }
        }
        let host = general_view(&session, "a", StreamState::Ready);
        assert_eq!(host.get("peer"), Some(&Value::Null));
        assert_eq!(host["request_count"], 2);
        assert_eq!(host["peer_requesting"], true);
        assert_eq!(
            host["members"],
            json!([
                {"id":"a","label":"You","me":true,"host":true,"requesting":false},
                {"id":b,"label":b,"me":false,"host":false,"requesting":true},
                {"id":c,"label":c,"me":false,"host":false,"requesting":true}
            ])
        );
        let guest = general_view(&session, c, StreamState::Ready);
        assert_eq!(guest["target"], "2:0:7");
        assert_eq!(guest["requesting"], true);
        assert_eq!(guest["peer_requesting"], true);
        for op in ["grant", "decline"] {
            assert!(host["controls"].as_array().unwrap().contains(&json!(op)));
            assert!(!guest["controls"].as_array().unwrap().contains(&json!(op)));
        }
        let cancel = session.snapshot().input(b, Command::Cancel);
        assert!(session.step(b, cancel, 0).unwrap());
        let last = general_view(&session, c, StreamState::Ready);
        assert_eq!(last["requesting"], true);
        assert_eq!(last["peer_requesting"], false);
        assert_eq!(
            general_view(&session, "a", StreamState::Ready)["controls"],
            host["controls"]
        );
    }

    #[test]
    fn interrupted_general_hosts_have_no_paired_recovery_controls() {
        let mut session = Session::new("s", "a", "media", "Film", 100, 0).unwrap();
        assert!(session.disconnect("a", "s", 0, 0).unwrap());
        for stream in [StreamState::Offline, StreamState::Negotiating] {
            assert_eq!(
                general_view(&session, "a", stream)["controls"],
                json!(["dismiss"])
            );
        }
        assert_eq!(
            general_view(&session, "a", StreamState::Ready)["controls"],
            json!(["host", "dismiss"])
        );
    }

    #[test]
    fn controls_follow_roles_requests_and_the_end_of_media() {
        let (mut a, mut b) = pair();
        let controls = |c: &Coordinator| c.view(0).unwrap()["controls"].clone();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        exchange(&mut b, &mut a, json!({"op":"join"}), 0, 0, 0);
        let view = b.view(0).unwrap();
        assert_eq!(view["me"], "b");
        assert_eq!(view["peer"], "a");
        assert_eq!(
            view["members"],
            json!([
                {"id":"a","label":"a","me":false,"host":true,"requesting":false},
                {"id":"b","label":"You","me":true,"host":false,"requesting":false}
            ])
        );
        assert_eq!(view["ended_at_end"], false);
        assert_eq!(
            controls(&b),
            json!(["pause_for_me", "ready", "leave", "request", "escape"])
        );
        exchange(&mut b, &mut a, json!({"op":"request"}), 0, 0, 0);
        assert_eq!(
            controls(&b),
            json!(["pause_for_me", "ready", "leave", "cancel", "escape"])
        );
        assert_eq!(
            controls(&a),
            json!([
                "pause_for_me",
                "ready",
                "leave",
                "play",
                "seek",
                "set_rate",
                "grant",
                "decline",
                "escape"
            ])
        );
        exchange(&mut a, &mut b, json!({"op":"grant","member":"b"}), 0, 0, 0);
        assert_eq!(
            controls(&a),
            json!([
                "pause_for_me",
                "ready",
                "leave",
                "request",
                "reclaim",
                "escape"
            ])
        );
        exchange(&mut b, &mut a, json!({"op":"play"}), 0, 0, 0);
        assert_eq!(
            controls(&b),
            json!([
                "pause_for_me",
                "ready",
                "leave",
                "pause",
                "seek",
                "set_rate",
                "release",
                "escape"
            ])
        );
        let end = b.view(1_690_000).unwrap();
        assert_eq!(end["ended_at_end"], true);
        assert_eq!(end["playing"], false);
        assert_eq!(
            end["controls"],
            json!([
                "pause_for_me",
                "ready",
                "leave",
                "seek",
                "set_rate",
                "release",
                "escape"
            ])
        );
    }

    #[test]
    fn only_the_current_player_target_can_report_sync() {
        let (mut a, mut b) = pair();
        let mut oversized = host();
        oversized["duration_ms"] = json!(MAX_EXACT + 1);
        assert_eq!(
            act(&mut a, oversized, 0).error,
            Some(Error::Core(WatchError::InvalidSession))
        );
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        assert!(b.view(0).unwrap()["target"].is_null());
        exchange(&mut b, &mut a, json!({"op":"join"}), 0, 0, 0);
        let ready = |c: &Coordinator| json!({"op":"ready","target":c.view(0).unwrap()["target"]});
        let first = ready(&b);
        let effect = act(&mut b, first.clone(), 0);
        assert!(effect.send.is_none() && effect.error.is_none());
        assert_eq!(b.view(0).unwrap()["status"], "in_sync");
        assert_eq!(a.view(0).unwrap()["status"], "syncing");
        act(&mut b, json!({"op":"pause_for_me","position_ms":0}), 0);
        act(&mut b, json!({"op":"rejoin"}), 0);
        assert_eq!(act(&mut b, first, 0).error, Some(Error::StaleRequest));
        let second = ready(&b);
        exchange(
            &mut a,
            &mut b,
            json!({"op":"seek","position_ms":1200}),
            0,
            0,
            0,
        );
        assert_eq!(act(&mut b, second, 0).error, Some(Error::StaleRequest));
        assert_eq!(b.view(0).unwrap()["status"], "syncing");
        let current = ready(&b);
        assert_eq!(act(&mut b, current, 0).error, None);
        assert_eq!(b.view(0).unwrap()["status"], "in_sync");
    }

    #[test]
    fn authority_and_crossing_inputs() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        exchange(&mut b, &mut a, json!({"op":"join"}), 0, 0, 0);
        let spoof = act(&mut b, json!({"op":"play","actor":"a"}), 0);
        assert_eq!(spoof.error, Some(Error::InvalidCommand));
        assert!(spoof.send.is_none());
        let play = wire(act(&mut b, json!({"op":"play"}), 0));
        let reply = wire(a.receive(play.clone(), 0));
        assert_eq!(
            b.receive(reply, 0).error,
            Some(Error::Core(WatchError::NotController))
        );
        assert!(matches!(
            wire(a.receive(play, 0)),
            Message::Reply {
                result: Err(Error::StaleRequest),
                ..
            }
        ));
        exchange(&mut b, &mut a, json!({"op":"request"}), 0, 0, 0);
        assert_eq!(a.view(0).unwrap()["request_count"], 1);
        exchange(&mut a, &mut b, json!({"op":"grant","member":"b"}), 0, 0, 0);
        assert_eq!(b.view(0).unwrap()["can_control"], true);
        exchange(&mut b, &mut a, json!({"op":"play"}), 0, 0, 0);
        let late = wire(act(&mut b, json!({"op":"pause"}), 1));
        let reclaim = wire(act(&mut a, json!({"op":"reclaim"}), 1));
        let refused = wire(a.receive(late, 2));
        let ack = wire(b.receive(reclaim, 2));
        assert_eq!(a.receive(ack, 3).error, None);
        assert_eq!(b.receive(refused, 3).error, Some(Error::StaleRevision));
        for c in [&a, &b] {
            let s = c.view(4).unwrap();
            assert_eq!(s["playing"], true);
            assert_eq!(s["controller"], "a");
            assert_eq!(s["position_ms"], 4);
        }
    }

    #[test]
    fn responses_never_complete_another_command_even_after_disconnect() {
        let (mut a, mut b) = pair();
        assert!(a.line(br#"{"op":"snapshot"}"#, true, 0).is_none());
        let offer = wire(act(&mut a, host(), 0));
        assert_eq!(
            act(&mut a, json!({"op":"play"}), 1).error,
            Some(Error::Busy)
        );
        let old = wire(b.receive(offer, 1));
        let disconnected = a.disconnect(2);
        assert_eq!(disconnected.seq, Some(42));
        assert_eq!(disconnected.error, Some(Error::Disconnected));
        b.disconnect(2);
        assert_eq!(b.view(2).unwrap()["status"], "interrupted");
        let new = wire(act(&mut a, host(), 2));
        assert_eq!(a.receive(old, 2).error, Some(Error::StaleResponse));
        assert_eq!(a.view(2).unwrap()["pending"], true);
        let reply = wire(b.receive(new, 3));
        assert_eq!(a.receive(reply, 4).seq, Some(42));
        let stale = json!({"op":"watch","action":{"op":"play"},"session":a.view(4).unwrap()["session"],"revision":1});
        let event = a
            .line(&serde_json::to_vec(&stale).unwrap(), true, 4)
            .unwrap();
        assert_eq!(event.error, Some(Error::StaleRevision));
        assert!(event.send.is_none());
    }

    #[test]
    fn new_transport_id_cannot_authorize_an_old_member_sequence() {
        let (mut a, mut b) = pair();
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        exchange(&mut b, &mut a, json!({"op":"join"}), 0, 0, 0);
        exchange(&mut b, &mut a, json!({"op":"request"}), 0, 0, 0);
        let mut stale = wire(act(&mut b, json!({"op":"cancel"}), 1));
        let Message::Request {
            request: Request::Apply(input),
            ..
        } = &mut stale
        else {
            unreachable!()
        };
        input.seq -= 1;
        let reply = wire(a.receive(stale, 2));
        assert_eq!(b.receive(reply, 3).error, Some(Error::StaleRequest));
        assert_eq!(a.view(3).unwrap()["request_count"], 1);
    }

    #[test]
    fn audience_checked_at_both_ends_and_resume_is_a_fresh_preview() {
        let (mut a, mut b) = pair();
        let mut denied = host();
        denied["chat"] = json!("#private");
        assert_eq!(
            act(&mut a, denied, 0).error,
            Some(Error::Core(WatchError::NotAllowed))
        );
        let mut offer = wire(act(&mut a, host(), 0));
        let Message::Request {
            request: Request::Offer { media, .. },
            ..
        } = &mut offer
        else {
            unreachable!()
        };
        media.chat = "#private".into();
        let rejected = wire(b.receive(offer, 0));
        assert_eq!(
            a.receive(rejected, 0).error,
            Some(Error::Core(WatchError::NotAllowed))
        );
        assert!(b.view(0).unwrap().is_null());
        exchange(&mut a, &mut b, host(), 0, 0, 0);
        exchange(&mut b, &mut a, json!({"op":"join"}), 0, 0, 0);
        exchange(&mut a, &mut b, json!({"op":"play"}), 0, 0, 0);
        let old = a.view(0).unwrap();
        a.disconnect(100);
        b.disconnect(105);
        assert_eq!(a.view(150).unwrap()["position_ms"], 100);
        assert_eq!(
            act(&mut b, json!({"op":"resume"}), 150).error,
            Some(Error::Core(WatchError::NotHost))
        );
        exchange(&mut a, &mut b, json!({"op":"resume"}), 200, 200, 200);
        let preview = b.view(250).unwrap();
        assert_eq!(preview["position_ms"], 100);
        assert_eq!(preview["status"], "preview");
        assert_ne!(preview["session"], old["session"]);
        assert_eq!(preview["member_count"], 1);
    }
}
