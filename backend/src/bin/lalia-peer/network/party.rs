//! A General party lives on the host's full links. Chat synchronization,
//! delivery receipts and file transfers never wait for a watch response.
#[path = "party/link.rs"]
mod link;

use super::{Directory, Live, attachments::Files};
use iroh::EndpointId;
use lalia::{
    transport,
    watch::{Action, Error, RoomView, StreamState, player_target},
};
use lalia_core::watch::{
    Anchor, Command, Input, Session, Snapshot, State, Status, Viewer, WatchError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};
use tokio::sync::mpsc;

const EXACT: u64 = (1 << 53) - 1;
const MAX_MEMBERS: usize = lalia::network_routes::MAX_LINKS + 1;
type Completion = (Option<u64>, Option<String>);
pub(super) struct Event(link::Event);

// Actor identity never comes from a request field. The host alone sequences
// the room. A guest accepts changes to its own visit only as a direct answer
// to its pending request, never on the strength of a host roster alone.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Frame {
    Available(bool),
    Apply {
        id: u64,
        input: Input,
    },
    Refused {
        id: u64,
        error: Error,
    },
    Update {
        answer: Option<u64>,
        state: Snapshot,
    },
    Stop {
        session: String,
    },
}

#[derive(Default)]
struct Peer {
    connection: usize,
    link: Option<link::Link>,
    repaired: bool,
    anchor: Option<Anchor>,
    advertised: bool,
    available: bool,
    // A preview can arrive before its signed file post or its authors.
    offer: Option<Snapshot>,
    ignored: Option<String>,
    sent: Option<(String, u64)>,
    received: u64,
}

impl Peer {
    fn invitation(&self, directory: &Directory, files: &Files) -> Option<String> {
        let state = self.offer.as_ref()?;
        if !self.ready() || !eligible(directory, state) {
            return None;
        }
        files.watch_chat(&state.media_id, false)
    }

    fn ready(&self) -> bool {
        self.advertised
            && self.available
            && self.anchor.is_some()
            && self.link.as_ref().is_some_and(|l| !l.closing())
    }

    fn send(&mut self, frame: Frame) -> bool {
        let Some(link) = self.link.as_mut() else {
            return false;
        };
        if link.send(serde_json::to_vec(&frame).unwrap()) {
            return true;
        }
        if !link.closing() {
            self.link = None;
        }
        false
    }

    fn publish(&mut self, state: &Snapshot, answer: Option<u64>) {
        if !self.ready()
            || (answer.is_none()
                && self
                    .sent
                    .as_ref()
                    .is_some_and(|(id, rev)| id == &state.session && *rev == state.revision))
        {
            return;
        }
        if self.sent.is_none() && !matches!(state.state, State::Active { .. }) {
            return;
        }
        if self.send(Frame::Update {
            answer,
            state: state.clone(),
        }) {
            self.sent = Some((state.session.clone(), state.revision));
        }
    }
}

enum Authority {
    Host(Session),
    // A private player uses the same clock and controls, but is never
    // published and cannot accept any remote input.
    Solo(Session, Access),
    Guest(EndpointId, Snapshot, GuestView),
}

impl Authority {
    fn state(&self) -> &Snapshot {
        match self {
            Self::Host(session) | Self::Solo(session, _) => session.snapshot(),
            Self::Guest(_, state, _) => state,
        }
    }
}

enum Access {
    Granted,
    LocalOnly,
}

// The snapshot owns live membership. Only keep what it cannot say:
// why a preview is visible, whether it was hidden, and who was actually
// watching immediately before the final (empty) membership arrived.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GuestView {
    Visible,
    Left,
    Hidden { left: bool },
    Handoff,
}

impl GuestView {
    fn dismiss(&mut self) {
        *self = Self::Hidden {
            left: *self == Self::Left,
        };
    }

    fn reopen(&mut self) -> Result<(), Error> {
        let Self::Hidden { left } = *self else {
            return Err(Error::StaleRequest);
        };
        *self = if left { Self::Left } else { Self::Visible };
        Ok(())
    }

    fn update(&mut self, old: &Snapshot, new: &Snapshot, local: &str, action: Option<&Command>) {
        if new.state == State::Ended && old.members.contains_key(local) {
            *self = Self::Handoff;
        } else if let Some(command) = action {
            *self = if *command == Command::Leave {
                Self::Left
            } else {
                Self::Visible
            };
        }
    }
}

struct Room {
    // Derived from the signed file. A detached solo player can outlive it.
    chat: String,
    authority: Authority,
    viewer: Viewer,
    epoch: u64,
}

impl Room {
    fn new(chat: String, authority: Authority) -> Self {
        Self {
            chat,
            authority,
            viewer: Viewer::default(),
            epoch: 0,
        }
    }

    fn state(&self) -> &Snapshot {
        self.authority.state()
    }

    fn authorized(&self, files: &Files, hosting: bool) -> bool {
        files.watch_chat(&self.state().media_id, hosting).as_ref() == Some(&self.chat)
    }

    fn active(&self) -> bool {
        matches!(self.state().state, State::Active { .. })
    }

    fn can_continue(&self) -> bool {
        matches!(self.authority, Authority::Guest(_, _, GuestView::Handoff))
    }

    fn dismissed(&self) -> bool {
        matches!(
            self.authority,
            Authority::Guest(_, _, GuestView::Hidden { .. })
        )
    }

    fn local_only(&self) -> bool {
        matches!(self.authority, Authority::Solo(_, Access::LocalOnly))
    }
}

struct Pending {
    id: u64,
    seq: u64,
    command: Command,
}

// The event loop publishes the changed view before it drains the receipt.
// A second terminal event in that interval must not replace the answer.
enum Request {
    Idle,
    Waiting(Pending),
    Answered { seq: u64, result: Result<(), Error> },
}

impl Request {
    fn pending(&self) -> Option<&Pending> {
        match self {
            Self::Waiting(command) => Some(command),
            Self::Idle | Self::Answered { .. } => None,
        }
    }

    fn finish(&mut self, result: Result<(), Error>) {
        if let Self::Waiting(pending) = self {
            *self = Self::Answered {
                seq: pending.seq,
                result,
            };
        }
    }
}

pub(super) struct Parties {
    zero: Instant,
    peers: BTreeMap<EndpointId, Peer>,
    tx: mpsc::Sender<link::Event>,
    rx: mpsc::Receiver<link::Event>,
    room: Option<Room>,
    next: u64,
    request: Request,
}

impl Default for Parties {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(128);
        Self {
            zero: Instant::now(),
            peers: BTreeMap::new(),
            tx,
            rx,
            room: None,
            next: 0,
            request: Request::Idle,
        }
    }
}

fn admitted(directory: &Directory, id: EndpointId) -> bool {
    directory
        .local_grant(id)
        .is_some_and(|grant| directory.roster.permits_general(&grant))
}

fn eligible(directory: &Directory, state: &Snapshot) -> bool {
    state.members.keys().all(|id| {
        id.parse::<EndpointId>()
            .is_ok_and(|key| key.to_string() == *id && admitted(directory, key))
    })
}

// A viewer can learn about a removal before the host does. End its visit
// at both ends; otherwise the host can leave control with a viewer that
// already stopped, and its next offer would still show the viewer joined.
fn interrupt(state: &mut Snapshot, host: Option<&mut Peer>) {
    if let Some(host) = host.filter(|p| p.ready()) {
        host.send(Frame::Stop {
            session: state.session.clone(),
        });
    }
    state.state = State::Interrupted;
    state.members.clear();
    state.playback.playing = false;
}

fn member_labels<'a>(names: &'a Value, state: &Snapshot) -> impl Fn(&str) -> String + use<'a> {
    // Equal IDs are the same account on several devices. Only distinct
    // neighbors in sorted order can lengthen the common display width.
    fn width<'a>(ids: impl Iterator<Item = &'a str>) -> usize {
        let mut sorted: Vec<_> = ids.collect();
        sorted.sort_unstable();
        sorted.dedup();
        sorted.windows(2).fold(8, |len, pair| {
            let common = pair[0]
                .bytes()
                .zip(pair[1].bytes())
                .take_while(|(a, b)| a == b)
                .count();
            len.max(common + 1)
        })
    }
    let endpoints = state.members.keys().map(String::as_str);
    let devices = width(endpoints.clone());
    let accounts = width(endpoints.filter_map(|id| names[id]["account"].as_str()));
    move |id| {
        let hint = &names[id];
        let name = hint["local_label"]
            .as_str()
            .or_else(|| hint["self_name"].as_str());
        let device = &id[..devices];
        let code = match hint["account"].as_str() {
            Some(account) => format!("{} / {device}", &account[..accounts]),
            None => device.to_owned(),
        };
        match name {
            Some(name) => format!("\u{2068}{name}\u{2069} · {code}"),
            None => code,
        }
    }
}

fn valid(state: &Snapshot, host: EndpointId) -> bool {
    let p = state.playback;
    state.host == host.to_string()
        && state
            .session
            .strip_prefix(&format!("{host}:"))
            .is_some_and(|nonce| {
                nonce.len() == 32
                    && nonce
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
        && state.title.len() <= 1024
        && state.media_id.len() <= 1024
        && state.duration_ms <= EXACT
        && Session::new(
            &state.session,
            &state.host,
            &state.media_id,
            &state.title,
            state.duration_ms,
            0,
        )
        .is_ok()
        && state.revision <= EXACT
        && state.playback_revision <= state.revision
        && state.grant <= state.revision
        && p.position_ms <= state.duration_ms
        && p.as_of_ms <= EXACT
        && (250..=4000).contains(&p.rate_milli)
        && state.members.len() <= MAX_MEMBERS
        && state.members.iter().all(|(id, m)| {
            (m.instance == 0) == (id == &state.host)
                && m.instance <= state.revision
                && (!m.requesting || !state.can_control(id))
        })
        && match &state.state {
            State::Active { controller } => {
                state.members.contains_key(&state.host) && state.members.contains_key(controller)
            }
            State::Ended => !p.playing && state.members.is_empty(),
            State::Interrupted => false,
        }
}

fn follows(old: &Snapshot, new: &Snapshot, local: &str, action: Option<&Command>) -> bool {
    if new.session != old.session
        || new.media_id != old.media_id
        || new.title != old.title
        || new.duration_ms != old.duration_ms
        || new.revision <= old.revision
        || new.grant < old.grant
        || new.playback_revision < old.playback_revision
        || new.playback.as_of_ms < old.playback.as_of_ms
        || (new.playback_revision == old.playback_revision && new.playback != old.playback)
    {
        return false;
    }
    if new.state == State::Ended {
        return action.is_none();
    }
    let before = old.members.get(local);
    let after = new.members.get(local);
    match (before, after, action) {
        (None, None, None) | (Some(_), None, Some(Command::Leave)) => true,
        (None, Some(m), Some(Command::Join)) => {
            m.last_seq == 0 && !m.requesting && !new.can_control(local)
        }
        (_, _, Some(Command::Join | Command::Leave)) => false,
        (Some(old_member), Some(member), _) => {
            // Only our own answered command can spend a visit sequence.
            old_member.instance == member.instance
                && old_member.last_seq.checked_add(u64::from(action.is_some()))
                    == Some(member.last_seq)
                && (!new.can_control(local) || old.can_control(local) || old_member.requesting)
                && (!member.requesting
                    || old_member.requesting
                    || action == Some(&Command::Request))
        }
        _ => false,
    }
}

impl Parties {
    pub(super) fn solo_media(&self) -> Option<&str> {
        let room = self.room.as_ref()?;
        matches!(room.authority, Authority::Solo(..)).then(|| room.state().media_id.as_str())
    }

    pub(super) fn detach_player(&mut self) {
        if let Some(room) = &mut self.room
            && let Authority::Solo(_, access) = &mut room.authority
        {
            *access = Access::LocalOnly;
        }
    }

    pub(super) fn local_only(&self) -> bool {
        self.room.as_ref().is_some_and(Room::local_only)
    }

    fn now(&self) -> u64 {
        self.zero.elapsed().as_millis() as u64
    }

    fn stop(&mut self) {
        self.request.finish(Err(Error::Disconnected));
        let Some(room) = self.room.take() else { return };
        if !room.active() || matches!(room.authority, Authority::Solo(..)) {
            return;
        }
        let session = &room.state().session;
        for (&id, peer) in &mut self.peers {
            if let Authority::Guest(host, ..) = room.authority {
                if id != host {
                    continue;
                }
                peer.ignored = Some(session.clone());
            } else if peer.sent.is_none() {
                continue;
            }
            if peer.ready() {
                peer.send(Frame::Stop {
                    session: session.clone(),
                });
            }
        }
    }

    // Reconcile link identities, not endpoint names alone. Replacement of a
    // connection ends its old membership before the next visit can start.
    fn refresh(
        &mut self,
        directory: &Directory,
        links: &BTreeMap<EndpointId, Live>,
        files: Option<&Files>,
    ) {
        let now = self.now();
        self.peers.retain(|id, p| {
            links.get(id).is_some_and(|live| {
                live.connection.stable_id() == p.connection
                    && live.connection.close_reason().is_none()
                    && admitted(directory, *id)
            })
        });
        for (&id, live) in links {
            if live.connection.alpn() != transport::ALPN
                || live.connection.close_reason().is_some()
                || !admitted(directory, id)
            {
                continue;
            }
            self.peers.entry(id).or_insert_with(|| Peer {
                connection: live.connection.stable_id(),
                link: Some(link::spawn(
                    live.connection.clone(),
                    self.zero,
                    self.tx.clone(),
                )),
                ..Peer::default()
            });
        }
        for peer in self.peers.values_mut() {
            if peer.anchor.is_some() && peer.link.is_some() && peer.advertised != files.is_some() {
                peer.advertised = files.is_some();
                peer.send(Frame::Available(peer.advertised));
            }
            if !peer.ready() {
                peer.offer = None;
                peer.sent = None;
            }
        }
        if self.local_only() {
            return;
        }
        let Some(files) = files else {
            self.stop();
            return;
        };
        if let Some(room) = &self.room
            && !room.authorized(files, matches!(room.authority, Authority::Host(_)))
        {
            self.stop();
        }
        if let Some(room) = self.room.as_mut().filter(|r| r.active()) {
            match &mut room.authority {
                Authority::Solo(..) => {}
                Authority::Host(session) => {
                    let s = session.snapshot();
                    let departed: Vec<_> = s
                        .members
                        .iter()
                        .filter(|(id, _)| **id != s.host)
                        .filter(|(id, _)| {
                            !id.parse::<EndpointId>()
                                .is_ok_and(|key| self.peers.get(&key).is_some_and(Peer::ready))
                        })
                        .map(|(id, m)| (id.clone(), m.instance))
                        .collect();
                    for (id, instance) in departed {
                        let session_id = session.snapshot().session.clone();
                        let _ = session.disconnect(&id, &session_id, instance, now);
                    }
                    if !self.peers.values().any(Peer::ready) {
                        let id = session.snapshot().session.clone();
                        let host = session.snapshot().host.clone();
                        let _ = session.disconnect(&host, &id, 0, now);
                    }
                }
                Authority::Guest(host, s, _) => {
                    if !self.peers.get(host).is_some_and(Peer::ready) || !eligible(directory, s) {
                        interrupt(s, self.peers.get_mut(host));
                        self.request.finish(Err(Error::Disconnected));
                    }
                }
            }
        }
        if let Some(Room {
            authority: Authority::Host(host),
            ..
        }) = &self.room
        {
            for peer in self.peers.values_mut() {
                peer.publish(host.snapshot(), None);
            }
        }
        // A faster guest rehosting must not decide what everybody else
        // watches. Keep incoming invitations queued until the viewer
        // gives up the paused player or finishes watching privately.
        if !self
            .room
            .as_ref()
            .is_some_and(|r| r.active() || r.can_continue())
        {
            for (&id, peer) in &mut self.peers {
                if let Some(chat) = peer.invitation(directory, files) {
                    let state = peer.offer.take().unwrap();
                    self.room = Some(Room::new(
                        chat,
                        Authority::Guest(id, state, GuestView::Visible),
                    ));
                    break;
                }
            }
        }
    }

    pub(super) async fn next(&mut self) -> Event {
        Event(self.rx.recv().await.unwrap())
    }
}

// Request numbers are scoped to the stream, independently of the visit
// and grant watermarks checked by Session. Refusals spend their number too.
fn apply_guest<'a>(
    room: Option<&'a mut Room>,
    actor: &str,
    last: &mut u64,
    id: u64,
    input: Input,
    now: u64,
) -> Result<&'a Snapshot, Error> {
    if id <= *last {
        return Err(Error::StaleRequest);
    }
    *last = id;
    let Some(Room {
        authority: Authority::Host(host),
        ..
    }) = room
    else {
        return Err(Error::NoSession);
    };
    if input.command == Command::Join && host.snapshot().members.len() >= MAX_MEMBERS {
        return Err(Error::Busy);
    }
    if !host.step(actor, input, now)? {
        return Err(Error::StaleRequest);
    }
    Ok(host.snapshot())
}

impl Event {
    #[cfg(test)]
    pub(super) fn is_withdrawal(&self) -> bool {
        matches!(&self.0.kind, link::Kind::Message(bytes)
            if matches!(serde_json::from_slice(bytes), Ok(Frame::Available(false))))
    }

    #[cfg(test)]
    pub(super) fn is_join(&self) -> bool {
        matches!(&self.0.kind, link::Kind::Message(bytes)
            if matches!(serde_json::from_slice(bytes), Ok(Frame::Apply {input: Input { command: Command::Join, .. }, ..})))
    }

    pub(super) fn apply(self, session: &mut super::Session<'_>) {
        let event = self.0;
        let local = session.local.to_string();
        let parties = &mut session.parties;
        let Some(peer) = parties.peers.get_mut(&event.endpoint) else {
            return;
        };
        let Some(link) = &peer.link else { return };
        if peer.connection != event.connection {
            return;
        }
        let active = || {
            session.links.get(&event.endpoint).filter(|live| {
                live.connection.stable_id() == event.connection
                    && live.connection.close_reason().is_none()
                    && admitted(&session.directory, event.endpoint)
            })
        };
        match event.kind {
            link::Kind::Reset => {
                // This terminal event follows all frames from the old task.
                // Allow one fresh handshake per full connection. Forget its
                // clock and availability, never its request watermark.
                peer.link = None;
                if !peer.repaired
                    && peer.anchor.is_some()
                    && let Some(live) = active()
                {
                    peer.repaired = true;
                    peer.anchor = None;
                    peer.advertised = false;
                    peer.available = false;
                    peer.link = Some(link::spawn(
                        live.connection.clone(),
                        parties.zero,
                        parties.tx.clone(),
                    ));
                }
            }
            link::Kind::Closed => peer.link = None,
            _ if link.closing() => (),
            link::Kind::Clock(anchor) | link::Kind::Ready(anchor) => peer.anchor = Some(anchor),
            link::Kind::Message(bytes) => {
                if active().is_none() {
                    return;
                }
                let frame = serde_json::from_slice(&bytes);
                if let Ok(Frame::Available(available)) = frame {
                    peer.available = available;
                } else if peer.ready()
                    && frame.ok().is_none_or(|frame| {
                        !parties.receive(event.endpoint, frame, &local, &session.directory)
                    })
                {
                    parties.peers.get_mut(&event.endpoint).unwrap().link = None;
                }
            }
        }
    }
}

#[cfg(test)]
impl Parties {
    pub(super) fn has_stream(&self, endpoint: EndpointId) -> bool {
        self.peers[&endpoint].link.is_some()
    }

    pub(super) fn available(&self, endpoint: EndpointId) -> bool {
        self.peers[&endpoint].available
    }

    pub(super) fn reset_stream(&mut self, endpoint: EndpointId) {
        let peer = self.peers.get_mut(&endpoint).unwrap();
        assert!(peer.ready());
        peer.link.as_mut().unwrap().reset();
    }
}

impl Parties {
    fn receive(
        &mut self,
        sender: EndpointId,
        frame: Frame,
        local: &str,
        directory: &Directory,
    ) -> bool {
        let now = self.now();
        let peer = self.peers.get_mut(&sender).unwrap();
        let actor = sender.to_string();
        match frame {
            Frame::Apply { id, input } => {
                match apply_guest(
                    self.room.as_mut(),
                    &actor,
                    &mut peer.received,
                    id,
                    input,
                    now,
                ) {
                    Ok(snapshot) => peer.publish(snapshot, Some(id)),
                    Err(error) => return peer.send(Frame::Refused { id, error }),
                }
            }
            Frame::Stop { session } => {
                if peer.offer.as_ref().is_some_and(|s| s.session == session) {
                    peer.offer = None;
                }
                if let Some(room) = self.room.as_mut().filter(|r| r.state().session == session) {
                    match &mut room.authority {
                        Authority::Host(host) => {
                            if let Some(m) = host.snapshot().members.get(&actor) {
                                let _ = host.disconnect(&actor, &session, m.instance, now);
                            }
                        }
                        Authority::Guest(host, ..) if *host == sender => {
                            self.room = None;
                            self.request.finish(Err(Error::Disconnected));
                        }
                        _ => {}
                    }
                }
            }
            Frame::Refused { id, error } => {
                if self.request.pending().is_some_and(|p| p.id == id)
                    && matches!(&self.room, Some(Room { authority: Authority::Guest(host, ..), .. }) if *host == sender)
                {
                    self.request.finish(Err(error));
                }
            }
            Frame::Update { answer, state } => {
                if !valid(&state, sender) {
                    return false;
                }
                if peer.ignored.as_ref() == Some(&state.session) {
                    return true;
                }
                if let Some(room) = self.room.as_mut().filter(|r| r.active())
                    && let Authority::Guest(host, old, view) = &mut room.authority
                    && *host == sender
                {
                    let action = self
                        .request
                        .pending()
                        .filter(|p| Some(p.id) == answer)
                        .map(|p| &p.command);
                    if answer.is_some() != action.is_some() || !follows(old, &state, local, action)
                    {
                        return false;
                    }
                    if !eligible(directory, &state) {
                        interrupt(old, Some(peer));
                        if !state.members.contains_key(local) {
                            peer.offer = Some(state);
                        }
                        self.request.finish(Err(Error::Disconnected));
                        return true;
                    }
                    view.update(old, &state, local, action);
                    let ended = state.state == State::Ended;
                    *old = state;
                    if ended {
                        self.request.finish(Err(WatchError::Ended.into()));
                    } else if answer.is_some() {
                        self.request.finish(Ok(()));
                    }
                } else if answer.is_none() && !state.members.contains_key(local) {
                    peer.offer = (state.state != State::Ended).then_some(state);
                }
            }
            Frame::Available(_) => unreachable!(),
        }
        true
    }

    fn command(
        &mut self,
        seq: u64,
        mut value: Value,
        files: &Files,
        directory: &Directory,
        local: &str,
    ) -> Result<bool, Error> {
        let now = self.now();
        let action = serde_json::from_value::<Action>(value["action"].take())
            .map_err(|_| Error::InvalidCommand)?;
        if self.local_only()
            && !matches!(
                action,
                Action::Ready { .. }
                    | Action::Escape {}
                    | Action::Group(
                        Command::Leave
                            | Command::Play
                            | Command::Pause
                            | Command::Seek { .. }
                            | Command::SetRate { .. }
                    )
            )
        {
            return Err(WatchError::NotAllowed.into());
        }
        if !matches!(self.request, Request::Idle)
            && matches!(
                action,
                Action::Host(_)
                    | Action::Group(_)
                    | Action::Dismiss {}
                    | Action::Solo {}
                    | Action::Rehost {}
                    | Action::NextInvitation {}
            )
        {
            return Err(Error::Busy);
        }
        if let Action::Host(media) = action {
            if self.room.as_ref().is_some_and(Room::active) {
                return Err(Error::RoomActive);
            }
            if files.watch_chat(&media.media_id, true).as_ref() != Some(&media.chat) {
                return Err(WatchError::NotAllowed.into());
            }
            if !self.peers.values().any(Peer::ready) {
                return Err(Error::Disconnected);
            }
            let id = format!("{local}:{:032x}", rand::random::<u128>());
            let room = Session::new(
                &id,
                local,
                &media.media_id,
                &media.title,
                media.duration_ms,
                now,
            )?;
            if media.title.len() > 1024 || media.duration_ms > EXACT {
                return Err(WatchError::InvalidSession.into());
            }
            self.room = Some(Room::new(media.chat, Authority::Host(room)));
            return Ok(false);
        }
        let room = self.room.as_mut().ok_or(Error::NoSession)?;
        if value["session"] != room.state().session {
            return Err(WatchError::WrongSession.into());
        }
        if room.dismissed() && !matches!(action, Action::Escape {} | Action::Reopen {}) {
            return Err(Error::NoSession);
        }
        let state = room.authority.state();
        match action {
            Action::NextInvitation {} => {
                let Authority::Guest(current, ..) = room.authority else {
                    return Err(Error::NoSession);
                };
                if room.viewer.status(state, local) != Status::Preview {
                    return Err(Error::RoomActive);
                }
                if value["revision"].as_u64() != Some(state.revision) {
                    return Err(Error::StaleRevision);
                }
                // Cycle by endpoint, wrapping at the end. A preview has
                // no visit or outstanding command to transfer or cancel.
                let (next, chat) = self
                    .peers
                    .iter()
                    .filter_map(|(&id, p)| Some((id, p.invitation(directory, files)?)))
                    .min_by_key(|&(id, _)| (id <= current, id))
                    .ok_or(Error::StaleRequest)?;
                let state = self.peers.get_mut(&next).unwrap().offer.take().unwrap();
                let previous = std::mem::replace(
                    room,
                    Room::new(chat, Authority::Guest(next, state, GuestView::Visible)),
                );
                if let Authority::Guest(_, state, _) = previous.authority
                    && let Some(peer) = self.peers.get_mut(&current)
                {
                    peer.offer = Some(state);
                }
            }
            Action::Solo {} | Action::Rehost {} => {
                let solo = matches!(action, Action::Solo {});
                if !room.can_continue() || state.state != State::Ended {
                    return Err(Error::NoSession);
                }
                if value["revision"].as_u64() != Some(state.revision) {
                    return Err(Error::StaleRevision);
                }
                if !room.authorized(files, !solo) {
                    return Err(WatchError::NotAllowed.into());
                }
                if !solo && !self.peers.values().any(Peer::ready) {
                    return Err(Error::Disconnected);
                }
                // Copy only the final media and transport settings. No old
                // visits, control grants, requests or clock offsets survive.
                let id = format!("{local}:{:032x}", rand::random::<u128>());
                let mut session = Session::new(
                    &id,
                    local,
                    &state.media_id,
                    &state.title,
                    state.duration_ms,
                    now,
                )?;
                let p = state.playback;
                session.start_at(p.position_ms, p.rate_milli)?;
                *room = Room::new(
                    room.chat.clone(),
                    if solo {
                        Authority::Solo(session, Access::Granted)
                    } else {
                        Authority::Host(session)
                    },
                );
            }
            Action::Escape {} => self.stop(),
            Action::Dismiss {} => {
                if state.members.contains_key(local) {
                    return Err(Error::RoomActive);
                }
                if room.active() {
                    let Authority::Guest(_, _, view) = &mut room.authority else {
                        return Err(Error::RoomActive);
                    };
                    view.dismiss();
                } else {
                    self.room = None;
                }
            }
            Action::Reopen {} => {
                if room.viewer.status(state, local) != Status::Preview {
                    return Err(Error::StaleRequest);
                }
                let Authority::Guest(_, _, view) = &mut room.authority else {
                    return Err(Error::StaleRequest);
                };
                view.reopen()?;
            }
            Action::Ready { target } => {
                if player_target(state, local, room.epoch).as_ref() != Some(&target)
                    || room.viewer.status(state, local) != Status::Syncing
                {
                    return Err(Error::StaleRequest);
                }
                room.viewer.ready(state, local)?;
                // Do not run the private clock ahead of a missing block
                // or a decoder still seeking to the final frame. Only the
                // initial target auto-plays; a later pause stays paused.
                if let Authority::Solo(session, _) = &mut room.authority {
                    let s = session.snapshot();
                    if s.revision == 0 && s.playback.position_ms < s.duration_ms {
                        let play = s.input(local, Command::Play);
                        session.step(local, play, now)?;
                    }
                }
            }
            Action::PauseForMe { position_ms } => {
                if matches!(room.authority, Authority::Solo(..)) {
                    return Err(Error::Unsupported);
                }
                let next = room.epoch.checked_add(1).ok_or(WatchError::Exhausted)?;
                room.viewer.pause_for_me(state, local, position_ms)?;
                room.epoch = next;
            }
            Action::Rejoin {} => {
                if !state.members.contains_key(local) {
                    return Err(WatchError::NotJoined.into());
                }
                room.viewer.rejoin();
            }
            Action::Group(command) => {
                if command == Command::Join && !room.authorized(files, false) {
                    return Err(WatchError::NotAllowed.into());
                }
                if value["revision"].as_u64() != Some(state.revision) {
                    return Err(Error::StaleRevision);
                }
                if !room.active() {
                    return Err(Error::NoSession);
                }
                let input = state.input(local, command.clone());
                match &mut room.authority {
                    Authority::Solo(..) if command == Command::Leave => self.room = None,
                    Authority::Host(host) | Authority::Solo(host, _) => {
                        if !host.step(local, input, now)? {
                            return Err(Error::StaleRequest);
                        }
                    }
                    Authority::Guest(id, ..) => {
                        let peer = self
                            .peers
                            .get_mut(id)
                            .filter(|p| p.ready())
                            .ok_or(Error::Disconnected)?;
                        self.next = self.next.checked_add(1).ok_or(WatchError::Exhausted)?;
                        if command == Command::Join {
                            peer.link.as_mut().unwrap().sample();
                        }
                        if !peer.send(Frame::Apply {
                            id: self.next,
                            input,
                        }) {
                            return Err(Error::Disconnected);
                        }
                        self.request = Request::Waiting(Pending {
                            id: self.next,
                            seq,
                            command,
                        });
                        return Ok(true);
                    }
                }
            }
            _ => return Err(Error::Unsupported),
        }
        Ok(false)
    }

    fn decorate(&self, out: &mut Value, local: &str, files: Option<&Files>, directory: &Directory) {
        let allowed = files.is_some();
        let ready = allowed && self.peers.values().any(Peer::ready);
        let stream = if ready {
            StreamState::Ready
        } else {
            StreamState::Offline
        };
        out["watch_stream"] = json!(stream);
        out["watch_available"] = ready.into();
        out["watch_can_retry"] = false.into();
        out["watch_chats"] = if allowed {
            out["file_offer_chats"].clone()
        } else {
            json!([])
        };
        out["watch"] = Value::Null;
        if let Some(room) = &self.room {
            let state = room.state();
            let anchor = match room.authority {
                Authority::Host(_) | Authority::Solo(..) => None,
                Authority::Guest(id, ..) => self.peers.get(&id).and_then(|p| p.anchor),
            }
            .unwrap_or(Anchor {
                local_ms: 0,
                peer_ms: 0,
            });
            out["watch"] = RoomView {
                snapshot: state,
                viewer: &room.viewer,
                anchor,
                local,
                chat: &room.chat,
                target_epoch: room.epoch,
                dismissed: room.dismissed(),
                left: matches!(room.authority, Authority::Guest(_, _, GuestView::Left)),
                pending: self.request.pending().is_some(),
                stream: if matches!(room.authority, Authority::Solo(..)) {
                    StreamState::Ready
                } else {
                    stream
                },
                pair: None,
                peer_escaped: false,
                peer_wants_to_host: false,
            }
            .render_with_labels(self.now(), member_labels(&out["network_names"], state))
            .unwrap_or_else(|error| {
                json!({
                    "session":state.session, "error":error, "controls":["escape"], "online":ready,
                    "pending":self.request.pending().is_some()
                })
            });
            let view = &mut out["watch"];
            if view["status"] == "dismissed" {
                // Keep Reopen on the original signed card without projecting playback.
                view["media_id"] = json!(state.media_id);
            }
            if view["error"].is_null()
                && let Some(controls) = view["controls"].as_array_mut()
            {
                if room.can_continue() {
                    controls.push(json!("solo"));
                    if ready && files.is_some_and(|f| room.authorized(f, true)) {
                        controls.push(json!("rehost"));
                    }
                } else if matches!(room.authority, Authority::Solo(..)) {
                    controls.retain(|op| {
                        op != "pause_for_me" && !(state.revision == 0 && op == "play")
                    });
                    view["solo"] = true.into();
                    view["online"] = (ready && !room.local_only()).into();
                    if room.local_only() {
                        view["local_only"] = true.into();
                    }
                }
                if (room.can_continue() || view["status"] == "preview")
                    && let Some(files) = files
                {
                    let waiting = self
                        .peers
                        .values()
                        .filter_map(|p| p.invitation(directory, files))
                        .count();
                    if waiting > 0 {
                        view["invitations_waiting"] = waiting.into();
                        if !room.can_continue() {
                            view["controls"]
                                .as_array_mut()
                                .unwrap()
                                .push(json!("next_invitation"));
                        }
                    }
                }
            }
        }
    }

    pub(super) fn completion(&mut self) -> Option<Completion> {
        let Request::Answered { seq, result } = &self.request else {
            return None;
        };
        let answer = (Some(*seq), result.as_ref().err().map(ToString::to_string));
        self.request = Request::Idle;
        Some(answer)
    }
}

impl super::Session<'_> {
    pub(super) fn can_watch(&self) -> bool {
        self.read_only().is_none()
            && self
                .general
                .as_ref()
                .is_some_and(|chat| chat.can_watch(&self.directory))
            && admitted(&self.directory, self.local)
    }

    pub(super) fn watch_view(&mut self, out: &mut Value) {
        let files = self.files.as_ref().filter(|_| self.can_watch());
        self.parties.refresh(&self.directory, &self.links, files);
        self.parties
            .decorate(out, &self.local.to_string(), files, &self.directory);
        if let Some(error) = out["error"].as_str()
            && serde_json::from_value::<Error>(Value::from(error)).is_ok()
        {
            out["error_kind"] = error.to_owned().into();
        }
    }

    pub(super) fn watch_command(&mut self, seq: Option<u64>, value: Value) -> Completion {
        let result = match (
            seq,
            self.files
                .as_ref()
                .filter(|_| self.can_watch() || self.parties.local_only()),
        ) {
            (Some(seq), Some(files)) => {
                self.parties
                    .command(seq, value, files, &self.directory, &self.local.to_string())
            }
            (None, _) => Err(Error::InvalidCommand),
            _ => Err(WatchError::NotAllowed.into()),
        };
        match result {
            Ok(true) => (None, None),
            Ok(false) => (seq, None),
            Err(error) => (seq, Some(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use lalia_core::GENERAL_CHAT;

    #[hegel::test(test_cases = 64, suppress_health_check = [hegel::HealthCheck::TooSlow])]
    fn handoff_requires_a_current_visit_at_the_last_update(tc: TestCase) {
        let tmp = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (a, b, directory, _) = runtime
            .block_on(super::super::paused::profiles(tmp.path()))
            .unwrap();
        let host = a.id();
        let actor = host.to_string();
        let local = b.id().to_string();
        let id = format!("{host}:{:032x}", 1);
        let mut session = Session::new(&id, &actor, "media", "Film", 10000, 0).unwrap();
        let mut parties = Parties {
            peers: BTreeMap::from([(host, Peer::default())]),
            room: Some(Room::new(
                GENERAL_CHAT.into(),
                Authority::Guest(host, session.snapshot().clone(), GuestView::Visible),
            )),
            ..Parties::default()
        };
        let files = Files::open(&tmp.path().join("bob")).unwrap();
        let render = |parties: &Parties| {
            let mut out = json!({});
            parties.decorate(&mut out, &local, Some(&files), &directory);
            out["watch"].take()
        };
        let update = |session: &Session, answer| Frame::Update {
            state: session.snapshot().clone(),
            answer,
        };
        let mut joined = false;
        let mut left = false;
        for tick in 1..=tc.draw(gs::integers::<u64>().max_value(16)) {
            if !joined && tc.draw(gs::booleans()) {
                for op in ["dismiss", "reopen"] {
                    let cmd = json!({"session":id, "action":{"op":op}});
                    assert_eq!(
                        parties.command(tick, cmd, &files, &directory, &local),
                        Ok(false)
                    );
                    assert_eq!(render(&parties)["status"] == "dismissed", op == "dismiss");
                }
            }
            let command = if joined {
                Command::Leave
            } else {
                Command::Join
            };
            let seq = tick + 100;
            parties.request = Request::Waiting(Pending {
                id: tick,
                seq,
                command: command.clone(),
            });
            let refuse = |id| Frame::Refused {
                id,
                error: Error::Busy,
            };
            assert!(parties.receive(host, refuse(tick - 1), &local, &directory));
            assert!(parties.completion().is_none());
            assert_eq!(render(&parties)["pending"], true);
            let rejected = tc.draw(gs::booleans());
            if rejected {
                assert!(parties.receive(host, refuse(tick), &local, &directory));
            } else {
                let input = session.snapshot().input(&local, command);
                session.step(&local, input, tick).unwrap();
                for wrong in [None, Some(tick + 1)] {
                    assert!(!parties.receive(host, update(&session, wrong), &local, &directory));
                    assert!(parties.completion().is_none());
                }
                assert!(parties.receive(host, update(&session, Some(tick)), &local, &directory));
                joined = !joined;
                left = !joined;
            }
            assert!(parties.receive(host, refuse(tick), &local, &directory));
            assert_eq!(
                parties.completion(),
                Some((Some(seq), rejected.then(|| Error::Busy.to_string())))
            );
            assert!(parties.completion().is_none());
            let view = render(&parties);
            assert_eq!(view["pending"], false);
            assert_eq!(view["reason"] == "left", left);
            assert_eq!(view["status"] == "preview", !joined);
        }
        if tc.draw(gs::booleans()) {
            session.disconnect(&actor, &id, 0, 17).unwrap();
            assert!(!parties.receive(host, update(&session, None), &local, &directory));
            assert!(parties.receive(host, Frame::Stop { session: id }, &local, &directory));
            assert!(render(&parties).is_null());
        } else {
            let leave = session.snapshot().input(&actor, Command::Leave);
            session.step(&actor, leave, 17).unwrap();
            assert!(parties.receive(host, update(&session, None), &local, &directory));
            let view = render(&parties);
            assert_eq!(view["reason"], "host_left");
            assert_eq!(
                view["controls"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("solo")),
                joined
            );
        }
    }

    #[tokio::test]
    async fn a_solo_room_without_a_player_cannot_outlive_its_grant_or_accept_visits()
    -> super::super::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (a, b, directory, _) = super::super::paused::profiles(tmp.path()).await?;
        let files = Files::open(&tmp.path().join("alice"))?;
        let media = format!("general:{}:{}", "1".repeat(64), "2".repeat(64));
        let solo = Session::new("s", &a.id().to_string(), &media, "Film", 10000, 0).unwrap();
        let visitor = b.id().to_string();
        let join = solo.snapshot().input(&visitor, Command::Join);
        let mut parties = Parties {
            room: Some(Room::new(
                GENERAL_CHAT.into(),
                Authority::Solo(solo, Access::Granted),
            )),
            ..Default::default()
        };
        assert_eq!(
            apply_guest(parties.room.as_mut(), &visitor, &mut 0, 1, join, 0),
            Err(Error::NoSession)
        );
        // Watch itself is enabled, but this signed event is no longer
        // available. Even without a remote link, refresh must stop it.
        parties.refresh(&directory, &BTreeMap::new(), Some(&files));
        assert!(parties.room.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn closed_and_pre_handshake_reset_are_terminal() -> super::super::Result<()> {
        use super::super::paused::{connect, profiles, session};

        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let (a, b, directory, _) = profiles(tmp.path()).await?;
        let mut host = session(&alice, directory.clone())?;
        let mut guest = session(&bob, directory)?;
        let (tx, _rx) = mpsc::channel(32);
        let (_a, _b) = tokio::try_join!(
            connect(&mut host, &a, &b, tx.clone()),
            connect(&mut guest, &b, &a, tx)
        )?;
        host.snapshot(None, None)?;
        guest.snapshot(None, None)?;
        // Dispatch Ready only at the host.
        host.parties.next().await.apply(&mut host);
        assert!(host.parties.peers[&b.id()].anchor.is_some());
        assert!(guest.parties.peers[&a.id()].anchor.is_none());
        for (side, endpoint, kind) in [
            (&mut host, b.id(), link::Kind::Closed),
            (&mut guest, a.id(), link::Kind::Reset),
        ] {
            assert!(side.parties.has_stream(endpoint));
            Event(link::Event {
                endpoint,
                connection: side.links[&endpoint].connection.stable_id(),
                kind,
            })
            .apply(side);
            assert!(!side.parties.has_stream(endpoint));
        }
        Ok(())
    }

    #[test]
    fn room_codes_distinguish_namesakes_and_their_devices() {
        let host = "0".repeat(64);
        let one = "a".repeat(64);
        let two = format!("{}b", &one[..63]);
        let other = "b".repeat(64);
        let mut room = Session::new("s", &host, "media", "Film", 100, 0).unwrap();
        for id in [&one, &two, &other] {
            room.step(id, room.snapshot().input(id, Command::Join), 1)
                .unwrap();
        }
        let names = json!({
            &one:{"account":"1".repeat(64), "self_name":"Sam"},
            &two:{"account":"1".repeat(64), "self_name":"Sam"},
            &other:{"account":format!("11111111{}", "2".repeat(56)),
                "self_name":"Taylor", "local_label":"Sam"}
        });
        let label = member_labels(&names, room.snapshot());
        assert_eq!(
            label(&one),
            format!("\u{2068}Sam\u{2069} · 111111111 / {one}")
        );
        assert_eq!(
            label(&two),
            format!("\u{2068}Sam\u{2069} · 111111111 / {two}")
        );
        assert_eq!(
            label(&other),
            format!("\u{2068}Sam\u{2069} · 111111112 / {other}")
        );
        assert_eq!(label(&host), host);
    }

    #[test]
    fn guests_cannot_reuse_request_numbers_or_overfill_the_host() {
        let host = Session::new("s", "host", "media", "Film", 10_000, 0).unwrap();
        let mut room = Room::new(GENERAL_CHAT.into(), Authority::Host(host));
        let mut last = 0;
        let join = room.state().input("one", Command::Join);
        assert_eq!(
            apply_guest(None, "one", &mut last, 2, join.clone(), 0),
            Err(Error::NoSession)
        );
        assert_eq!(
            apply_guest(Some(&mut room), "one", &mut last, 2, join.clone(), 0),
            Err(Error::StaleRequest)
        );
        apply_guest(Some(&mut room), "one", &mut last, 3, join, 1).unwrap();
        let ask = room.state().input("one", Command::Request);
        for id in [3, 2] {
            assert_eq!(
                apply_guest(Some(&mut room), "one", &mut last, id, ask.clone(), 2),
                Err(Error::StaleRequest)
            );
        }
        assert!(!room.state().members["one"].requesting);
        apply_guest(Some(&mut room), "one", &mut last, 4, ask, 3).unwrap();
        for n in 2..MAX_MEMBERS {
            let actor = n.to_string();
            let join = room.state().input(&actor, Command::Join);
            apply_guest(Some(&mut room), &actor, &mut 0, 1, join, 4).unwrap();
        }
        let full = room.state().clone();
        let extra = full.input("another", Command::Join);
        assert_eq!(
            apply_guest(Some(&mut room), "another", &mut 0, 1, extra, 5),
            Err(Error::Busy)
        );
        assert_eq!(room.state(), &full);
    }

    // Model two independent visit histories. The host can hand off to
    // either viewer; only the acting viewer should see a command receipt.
    #[hegel::test]
    fn guest_answers_and_broadcasts_agree_on_visits(tc: TestCase) {
        use Command::*;
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Visit {
            Outside,
            Watching,
            Asking,
            Controlling,
        }
        use Visit::*;
        let guests = ["a", "b"];
        let mut visits = [Outside; 2];
        let mut last = [0; 2];
        let host = Session::new("s", "host", "media", "Film", 10_000, 0).unwrap();
        let mut room = Room::new(GENERAL_CHAT.into(), Authority::Host(host));
        for tick in 1..=tc.draw(gs::integers::<u64>().min_value(8).max_value(32)) {
            let i = tc.draw(gs::integers::<usize>().max_value(1));
            let actor = guests[i];
            let old = room.state().clone();
            let host_controls = !visits.contains(&Controlling);
            let (command, next) = match visits[i] {
                Outside => (Join, Watching),
                Watching => tc.draw(gs::sampled_from(&[(Request, Asking), (Leave, Outside)])),
                Asking if host_controls && tc.draw(gs::booleans()) => (
                    Grant {
                        member: actor.into(),
                    },
                    Controlling,
                ),
                Asking => tc.draw(gs::sampled_from(&[(Cancel, Watching), (Leave, Outside)])),
                Controlling => tc.draw(gs::sampled_from(&[
                    (Seek { position_ms: tick }, Controlling),
                    (Release, Watching),
                    (Leave, Outside),
                ])),
            };
            let broadcast = matches!(command, Grant { .. });
            if broadcast {
                let Authority::Host(host) = &mut room.authority else {
                    unreachable!()
                };
                assert!(
                    host.step("host", old.input("host", command.clone()), tick)
                        .unwrap()
                );
            } else {
                let input = old.input(actor, command.clone());
                apply_guest(Some(&mut room), actor, &mut last[i], tick, input, tick).unwrap();
            }
            visits[i] = next;
            let state = room.state();
            assert_eq!(state.can_control("host"), !visits.contains(&Controlling));
            for (j, guest) in guests.iter().enumerate() {
                let action = (i == j && !broadcast).then_some(&command);
                assert!(follows(&old, state, guest, action));
                assert_eq!(state.members.contains_key(*guest), visits[j] != Outside);
                assert_eq!(state.can_control(guest), visits[j] == Controlling);
                if let Some(member) = state.members.get(*guest) {
                    assert_eq!(member.requesting, visits[j] == Asking);
                    let mut forged = state.clone();
                    forged.members.get_mut(*guest).unwrap().last_seq += 1;
                    assert!(!follows(&old, &forged, guest, action));
                }
            }
        }
    }

    #[test]
    fn a_host_cannot_silently_join_a_viewer_or_change_the_media() {
        let host = iroh::SecretKey::from_bytes(&[1; 32]).public();
        let other = iroh::SecretKey::from_bytes(&[2; 32]).public();
        let local = &other.to_string();
        let mut room = Session::new(
            &format!("{host}:{:032x}", 1),
            &host.to_string(),
            "media",
            "Film",
            10_000,
            0,
        )
        .unwrap();
        let preview = room.snapshot().clone();
        assert!(valid(&preview, host));
        assert!(!valid(&preview, other));
        let join = preview.input(local, Command::Join);
        room.step(local, join.clone(), 1).unwrap();
        let joined = room.snapshot().clone();
        assert!(follows(&preview, &joined, local, Some(&Command::Join)));
        assert!(!follows(&preview, &joined, local, None));
        assert!(!follows(&joined, &joined, local, Some(&Command::Join)));
        assert!(!follows(&joined, &preview, local, None));
        let mut substituted = joined.clone();
        substituted.media_id = "other".into();
        assert!(!follows(
            &preview,
            &substituted,
            local,
            Some(&Command::Join)
        ));
        let mut control = joined.clone();
        control.revision += 1;
        control.state = State::Active {
            controller: local.clone(),
        };
        assert!(!follows(&joined, &control, local, None));
        let leave = joined.input(local, Command::Leave);
        room.step(local, leave, 2).unwrap();
        assert!(!room.step(local, join, 3).unwrap());
        assert!(follows(
            &joined,
            room.snapshot(),
            local,
            Some(&Command::Leave)
        ));
        assert!(!follows(&joined, room.snapshot(), local, None));
    }
}
