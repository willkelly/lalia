//! The driver supplies unique session IDs, authenticated actors and monotonic
//! authority times. Bind paired rooms to their chat before offering them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Names for local and remote inputs, from the authenticated pair.
pub fn actors(peer: &crate::Peer) -> (&str, &str) {
    (&peer.local, &peer.remote)
}

/// Match paired note editor labels. This is local presentation metadata,
/// never an actor name or a field supplied by a watch message.
pub fn peer_label(peer: &crate::Peer) -> &str {
    let mut dms = peer.chats.iter().filter(|c| c.kind == crate::Kind::Dm);
    dms.next()
        .map(|c| c.name.strip_prefix('@').unwrap_or(&c.name))
        .filter(|s| !s.is_empty() && dms.next().is_none())
        .unwrap_or_else(|| peer.remote.get(..8).unwrap_or(&peer.remote))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchError {
    InvalidSession,
    InvalidActor,
    NotAllowed,
    WrongSession,
    Ended,
    Interrupted,
    NotJoined,
    StaleMembership,
    StaleGrant,
    FutureRevision,
    NotController,
    NotHost,
    NoRequest,
    InvalidRate,
    InvalidPosition,
    Clock,
    Exhausted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Playback {
    pub position_ms: u64,
    /// 1000 is normal speed; support 0.25× through 4×. Pause preserves it.
    pub rate_milli: u32,
    pub playing: bool,
    pub as_of_ms: u64,
}

/// Corresponding instants, supplied by the transport. Neither monotonic
/// clock's origin is meaningful on the other peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Anchor {
    pub peer_ms: u64,
    pub local_ms: u64,
}

impl Anchor {
    pub fn peer_at(self, local_ms: u64) -> Result<u64, WatchError> {
        local_ms
            .checked_sub(self.local_ms)
            .and_then(|elapsed| self.peer_ms.checked_add(elapsed))
            .ok_or(WatchError::Clock)
    }

    pub fn playback_at(self, s: &Snapshot, local_ms: u64) -> Result<Playback, WatchError> {
        // A fresh sample can arrive ahead of the estimated peer clock.
        let peer_ms = self.peer_at(local_ms)?.max(s.playback.as_of_ms);
        Ok(Playback {
            as_of_ms: local_ms,
            ..s.playback_at(peer_ms)?
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub instance: u64,
    pub last_seq: u64,
    pub requesting: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum State {
    Active { controller: String },
    Interrupted,
    Ended,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub session: String,
    pub revision: u64,
    pub media_id: String,
    pub title: String,
    pub duration_ms: u64,
    pub host: String,
    pub members: BTreeMap<String, Member>,
    pub state: State,
    pub grant: u64,
    pub playback: Playback,
    pub playback_revision: u64,
}

impl Snapshot {
    pub fn can_control(&self, actor: &str) -> bool {
        matches!(&self.state, State::Active { controller } if actor == controller)
    }

    /// Authority clock only. On a peer use `Anchor::playback_at`.
    pub fn playback_at(&self, now_ms: u64) -> Result<Playback, WatchError> {
        let mut p = self.playback;
        let elapsed = now_ms.checked_sub(p.as_of_ms).ok_or(WatchError::Clock)?;
        if p.playing {
            let advance = u128::from(elapsed) * u128::from(p.rate_milli) / 1000;
            let position = u128::from(p.position_ms) + advance;
            p.playing = position < u128::from(self.duration_ms);
            p.position_ms = u64::try_from(position)
                .unwrap_or(u64::MAX)
                .min(self.duration_ms);
        }
        p.as_of_ms = now_ms;
        Ok(p)
    }

    /// One command at a time. For a batch, allocate distinct increasing
    /// sequence numbers with `sequenced` against the same observed snapshot.
    pub fn input(&self, actor: &str, command: Command) -> Input {
        let seq = self
            .members
            .get(actor)
            .map_or(0, |m| m.last_seq.saturating_add(1));
        self.sequenced(actor, seq, command)
    }

    pub fn sequenced(&self, actor: &str, seq: u64, command: Command) -> Input {
        Input {
            session: self.session.clone(),
            instance: self.members.get(actor).map(|m| m.instance),
            seq,
            grant: self.grant,
            seen: self.revision,
            command,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub session: String,
    pub instance: Option<u64>,
    pub seq: u64,
    pub grant: u64,
    pub seen: u64,
    pub command: Command,
}

// Serde's internally tagged unit variants otherwise consume arbitrary
// fields even with deny_unknown_fields. Check the remaining map explicitly.
fn no_fields<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    Empty::deserialize(d).map(|_| ())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    #[serde(deserialize_with = "no_fields")]
    Join,
    #[serde(deserialize_with = "no_fields")]
    Leave,
    #[serde(deserialize_with = "no_fields")]
    Request,
    #[serde(deserialize_with = "no_fields")]
    Cancel,
    Grant {
        member: String,
    },
    Decline {
        member: String,
    },
    #[serde(deserialize_with = "no_fields")]
    Release,
    #[serde(deserialize_with = "no_fields")]
    Reclaim,
    #[serde(deserialize_with = "no_fields")]
    Play,
    #[serde(deserialize_with = "no_fields")]
    Pause,
    SetRate {
        rate_milli: u32,
    },
    Seek {
        position_ms: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    state: Snapshot,
    guest: Option<String>,
    last_ms: u64,
    last_instance: u64,
    // Retain a watermark after departure so replaying Join can't resurrect
    // a viewer. A pending request also belongs to this particular visit.
    participation: BTreeMap<String, u64>,
    last_transfer: Option<Input>,
}

impl Session {
    pub fn new(
        session: &str,
        host: &str,
        media_id: &str,
        title: &str,
        duration_ms: u64,
        now_ms: u64,
    ) -> Result<Self, WatchError> {
        if duration_ms == 0
            // Match the paired driver's single-line display labels.
            || title.contains(|c: char| c.is_control() || matches!(c,
                '\u{00ad}' | '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' |
                '\u{2028}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
            ))
            || [session, host, media_id, title]
                .into_iter()
                .any(crate::blank)
        {
            return Err(WatchError::InvalidSession);
        }
        let host_member = Member {
            instance: 0,
            last_seq: 0,
            requesting: false,
        };
        Ok(Self {
            guest: None,
            state: Snapshot {
                session: session.into(),
                revision: 0,
                media_id: media_id.into(),
                title: title.into(),
                duration_ms,
                host: host.into(),
                members: BTreeMap::from([(host.into(), host_member)]),
                state: State::Active {
                    controller: host.into(),
                },
                grant: 0,
                playback: Playback {
                    position_ms: 0,
                    rate_milli: 1000,
                    playing: false,
                    as_of_ms: now_ms,
                },
                playback_revision: 0,
            },
            last_ms: now_ms,
            last_instance: 0,
            participation: BTreeMap::new(),
            last_transfer: None,
        })
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.state
    }

    /// Bind the room to one configured chat and its authenticated pair.
    pub fn paired(mut self, peer: &crate::Peer, chat: &str) -> Result<Self, WatchError> {
        let guest = if self.state.host == peer.local {
            &peer.remote
        } else if self.state.host == peer.remote {
            &peer.local
        } else {
            return Err(WatchError::InvalidActor);
        };
        if !peer.allows(chat)
            || self.state.revision != 0
            || self.state.host == *guest
            || crate::blank(guest)
        {
            return Err(WatchError::NotAllowed);
        }
        self.guest = Some(guest.clone());
        Ok(self)
    }

    /// Resume under a fresh identity; nobody else's consent carries over.
    pub fn resume(&self, actor: &str, session: &str, now_ms: u64) -> Result<Self, WatchError> {
        let s = &self.state;
        if actor != s.host {
            return Err(WatchError::NotHost);
        }
        if s.state != State::Interrupted || session == s.session {
            return Err(WatchError::InvalidSession);
        }
        let mut next = Self::new(session, actor, &s.media_id, &s.title, s.duration_ms, now_ms)?;
        next.guest.clone_from(&self.guest);
        next.start_at(s.playback.position_ms, s.playback.rate_milli)?;
        Ok(next)
    }

    /// Initial paused target for a new offer, including a resumed one.
    pub fn start_at(&mut self, position_ms: u64, rate_milli: u32) -> Result<(), WatchError> {
        if self.state.revision != 0 {
            return Err(WatchError::InvalidSession);
        }
        if position_ms > self.state.duration_ms {
            return Err(WatchError::InvalidPosition);
        }
        if !(250..=4000).contains(&rate_milli) {
            return Err(WatchError::InvalidRate);
        }
        self.state.playback.position_ms = position_ms;
        self.state.playback.rate_milli = rate_milli;
        Ok(())
    }

    /// Capture session and instance when binding a connection to membership.
    /// A delayed disconnect must never look up the actor's new instance.
    pub fn disconnect(
        &mut self,
        actor: &str,
        session: &str,
        instance: u64,
        now_ms: u64,
    ) -> Result<bool, WatchError> {
        let input = Input {
            session: session.into(),
            instance: Some(instance),
            seq: 0,
            grant: 0,
            seen: 0,
            command: Command::Leave,
        };
        self.apply(actor, input, now_ms, true)
    }

    /// `Ok(false)` means a duplicate or superseded action. Only a change
    /// advances the snapshot revision. Independent actions can race.
    pub fn step(&mut self, actor: &str, input: Input, now_ms: u64) -> Result<bool, WatchError> {
        self.apply(actor, input, now_ms, false)
    }

    fn apply(
        &mut self,
        actor: &str,
        input: Input,
        now_ms: u64,
        disconnect: bool,
    ) -> Result<bool, WatchError> {
        use Command::*;
        use WatchError::*;
        let s = &mut self.state;
        if input.session != s.session {
            return Err(WrongSession);
        }
        if crate::blank(actor) {
            return Err(InvalidActor);
        }
        if actor != s.host && self.guest.as_ref().is_some_and(|guest| guest != actor) {
            return Err(NotAllowed);
        }
        if input.seen > s.revision {
            return Err(FutureRevision);
        }
        if now_ms < self.last_ms {
            return Err(Clock);
        }
        let member = s.members.get(actor);
        if input.command == Leave && member.is_none() {
            return Ok(false);
        }
        if s.state == State::Ended {
            return Err(Ended);
        }
        if s.state == State::Interrupted {
            return Err(Interrupted);
        }
        if input.command != Join {
            let member = member.ok_or(NotJoined)?;
            if input.instance != Some(member.instance) {
                return Err(StaleMembership);
            }
            if !matches!(input.command, Leave | Request | Cancel) && input.grant != s.grant {
                return if self.last_transfer.as_ref() == Some(&input) {
                    Ok(false)
                } else {
                    Err(StaleGrant)
                };
            }
            if !disconnect && input.seq <= member.last_seq {
                return Ok(false);
            }
        }
        let revision = s.revision.checked_add(1).ok_or(Exhausted)?;
        let controls = s.can_control(actor);
        let superseded = |name: &str| {
            self.participation
                .get(name)
                .is_some_and(|&r| r > input.seen)
        };
        let mut transfer = None;
        match &input.command {
            Join => {
                if member.is_some() || superseded(actor) {
                    return Ok(false);
                }
                if input.instance.is_some() {
                    return Err(StaleMembership);
                }
                // Both counters advance at most once per checked revision.
                self.last_instance += 1;
                s.members.insert(
                    actor.into(),
                    Member {
                        instance: self.last_instance,
                        last_seq: input.seq,
                        requesting: false,
                    },
                );
                self.participation.insert(actor.into(), revision);
            }
            Leave => {
                if actor == s.host {
                    s.playback = Playback {
                        playing: false,
                        ..s.playback_at(now_ms)?
                    };
                    s.playback_revision = revision;
                    s.state = if disconnect {
                        State::Interrupted
                    } else {
                        State::Ended
                    };
                    s.members.clear();
                } else {
                    s.members.remove(actor);
                    self.participation.insert(actor.into(), revision);
                    if controls {
                        transfer = Some(s.host.clone());
                    }
                }
            }
            Request | Cancel => {
                let want = input.command == Request;
                let member = s.members.get_mut(actor).unwrap();
                if controls || input.grant != s.grant {
                    return Ok(false);
                }
                if member.requesting != want {
                    member.requesting = want;
                    self.participation.insert(actor.into(), revision);
                }
            }
            Reclaim => {
                if actor != s.host {
                    return Err(NotHost);
                }
                if controls {
                    return Ok(false);
                }
                transfer = Some(s.host.clone());
            }
            _ if !controls => return Err(NotController),
            Release => {
                if actor == s.host {
                    return Ok(false);
                }
                transfer = Some(s.host.clone());
            }
            Grant { member } | Decline { member } => {
                if superseded(member) {
                    return Ok(false);
                }
                let target = s
                    .members
                    .get_mut(member)
                    .filter(|m| m.requesting)
                    .ok_or(NoRequest)?;
                if matches!(input.command, Grant { .. }) {
                    transfer = Some(member.clone());
                } else {
                    target.requesting = false;
                    self.participation.insert(member.clone(), revision);
                }
            }
            command => {
                let mut p = s.playback_at(now_ms)?;
                let before = p;
                match *command {
                    Play if p.position_ms == s.duration_ms => return Err(InvalidPosition),
                    Play => p.playing = true,
                    Pause => p.playing = false,
                    SetRate { rate_milli } if !(250..=4000).contains(&rate_milli) => {
                        return Err(InvalidRate);
                    }
                    SetRate { rate_milli } => p.rate_milli = rate_milli,
                    Seek { position_ms } if position_ms > s.duration_ms => {
                        return Err(InvalidPosition);
                    }
                    Seek { position_ms } => {
                        p.position_ms = position_ms;
                        p.playing &= position_ms < s.duration_ms;
                    }
                    _ => unreachable!(),
                }
                // Consume the sequence even on a same-frame seek: a late
                // repeat must not rewind or invalidate the loaded target.
                if p != before {
                    s.playback = p;
                    s.playback_revision = revision;
                }
            }
        }
        if let Some(member) = s.members.get_mut(actor) {
            member.last_seq = input.seq;
        }
        if let Some(controller) = transfer {
            // A grant/decline based on a prior request must not target
            // this member again after a handoff.
            if let State::Active { controller: old } = &s.state {
                self.participation.insert(old.clone(), revision);
            }
            s.members.get_mut(&controller).unwrap().requesting = false;
            self.participation.insert(controller.clone(), revision);
            s.state = State::Active { controller };
            s.grant += 1;
            self.last_transfer = Some(input);
        }
        s.revision = revision;
        self.last_ms = now_ms;
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Preview,
    Syncing,
    InSync,
    PausedHere(u64),
    Interrupted,
    Ended,
}

/// One local player across navigation. Ready is specific to the playback
/// target; a private pause survives group seeks but not a new membership.
#[derive(Clone, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Viewer {
    paused: Option<(String, u64, u64)>,
    ready: Option<(String, u64, u64)>,
}

impl Viewer {
    pub fn status(&self, s: &Snapshot, actor: &str) -> Status {
        if s.state == State::Interrupted {
            return Status::Interrupted;
        }
        if s.state == State::Ended {
            return Status::Ended;
        }
        let Some(member) = s.members.get(actor) else {
            return Status::Preview;
        };
        let current = |(session, instance, _): &(String, u64, u64)| {
            *session == s.session && *instance == member.instance
        };
        if let Some((_, _, position)) = self.paused.as_ref().filter(|p| current(p)) {
            Status::PausedHere(*position)
        } else if let Some((_, _, revision)) = self.ready.as_ref().filter(|r| current(r))
            && *revision == s.playback_revision
        {
            Status::InSync
        } else {
            Status::Syncing
        }
    }

    /// Report readiness against the snapshot actually loaded by the player.
    pub fn ready(&mut self, s: &Snapshot, actor: &str) -> Result<(), WatchError> {
        let member = s.members.get(actor).ok_or(WatchError::NotJoined)?;
        if let Some((session, instance, revision)) = &self.ready
            && *session == s.session
            && (*instance, *revision) >= (member.instance, s.playback_revision)
        {
            return Ok(());
        }
        if self.status(s, actor) == Status::Syncing {
            self.ready = Some((s.session.clone(), member.instance, s.playback_revision));
        }
        Ok(())
    }

    pub fn pause_for_me(
        &mut self,
        s: &Snapshot,
        actor: &str,
        displayed_ms: u64,
    ) -> Result<(), WatchError> {
        let member = s.members.get(actor).ok_or(WatchError::NotJoined)?;
        if displayed_ms > s.duration_ms {
            return Err(WatchError::InvalidPosition);
        }
        if !matches!(self.status(s, actor), Status::PausedHere(_)) {
            self.paused = Some((s.session.clone(), member.instance, displayed_ms));
            self.ready = None;
        }
        Ok(())
    }

    pub fn rejoin(&mut self) {
        self.paused = None;
    }

    /// A provisional target was rejected and its revision can be reused.
    pub fn invalidate_ready(&mut self) {
        self.ready = None;
    }
}

#[cfg(test)]
mod watch_tests {
    use super::{Command::*, WatchError::*, *};
    use hegel::{TestCase, generators as gs};

    fn cinema(id: &str) -> Session {
        Session::new(id, "host", "media:42", "Alpine Light", 1_690_000, 0).unwrap()
    }

    fn send(s: &mut Session, actor: &str, command: Command, now: u64) {
        let input = s.snapshot().input(actor, command);
        assert_eq!(s.step(actor, input.clone(), now), Ok(true));
        unchanged(s, actor, input, now, Ok(false));
    }

    fn unchanged(
        s: &mut Session,
        actor: &str,
        input: Input,
        now: u64,
        expected: Result<bool, WatchError>,
    ) {
        let before = s.clone();
        assert_eq!(s.step(actor, input, now), expected);
        assert_eq!(*s, before);
    }

    fn grant(member: &str) -> Command {
        Grant {
            member: member.into(),
        }
    }

    #[hegel::test]
    fn sequenced_batches_match_fresh_inputs(tc: TestCase) {
        let mut batch = cinema("a");
        send(&mut batch, "host", Play, 0);
        send(&mut batch, "viewer", Join, 0);
        let mut fresh = batch.clone();
        let initial = batch.snapshot().clone();
        let mut commands = vec![Pause, Seek { position_ms: 77 }, Request, Cancel];
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(16)) {
            let position_ms = tc.draw(gs::integers::<u64>().max_value(1000));
            commands.push(tc.draw(gs::sampled_from(&[
                Pause,
                Play,
                Seek { position_ms },
                Request,
                Cancel,
            ])));
        }
        let mut history = Vec::new();
        for (now, command) in (1..).zip(commands) {
            let actor = if matches!(command, Request | Cancel) {
                "viewer"
            } else {
                "host"
            };
            let current = fresh.snapshot().input(actor, command.clone());
            let input = initial.sequenced(actor, current.seq, command);
            let other = if actor == "host" { "viewer" } else { "host" };
            unchanged(&mut batch, other, input.clone(), now, Err(StaleMembership));
            assert_eq!(fresh.step(actor, current, now), Ok(true));
            assert_eq!(batch.step(actor, input.clone(), now), Ok(true));
            assert_eq!(batch, fresh);
            history.push((actor, input));
            let (actor, replay) = tc.draw(gs::sampled_from(&history));
            unchanged(&mut batch, actor, replay, now, Ok(false));
        }
    }

    #[test]
    fn jitter_and_same_frame_seeks_preserve_readiness() {
        let mut s = cinema("a");
        send(&mut s, "host", Play, 1100);
        let anchor = Anchor {
            peer_ms: 1000,
            local_ms: 500,
        };
        assert_eq!(
            anchor.playback_at(s.snapshot(), 590).unwrap().position_ms,
            0
        );
        assert_eq!(
            anchor.playback_at(s.snapshot(), 610).unwrap().position_ms,
            10
        );
        let mut v = Viewer::default();
        v.ready(s.snapshot(), "host").unwrap();
        let seek = s.snapshot().input("host", Seek { position_ms: 10 });
        assert_eq!(s.step("host", seek.clone(), 1110), Ok(true));
        unchanged(&mut s, "host", seek, 1200, Ok(false));
        assert_eq!(s.snapshot().playback_at(1200).unwrap().position_ms, 100);
        assert_eq!(v.status(s.snapshot(), "host"), Status::InSync);
    }

    #[test]
    fn interruption_requires_the_same_host_and_fresh_consent() {
        let peer = crate::Peer::new("host".into(), "viewer".into());
        assert_eq!(cinema("a").paired(&peer, "#elsewhere"), Err(NotAllowed));
        let mut s = cinema("a").paired(&peer, "#dev").unwrap();
        let join = s.snapshot().input("other", Join);
        unchanged(&mut s, "other", join, 0, Err(NotAllowed));
        send(&mut s, "host", Play, 0);
        send(&mut s, "viewer", Join, 10);
        let play = s.snapshot().input("host", Pause);
        unchanged(&mut s, "viewer", play, 10, Err(StaleMembership));
        let old = s.snapshot().input("viewer", Request);
        assert_eq!(s.disconnect("host", "a", 0, 20), Ok(true));
        assert_eq!(s.snapshot().state, State::Interrupted);
        assert_eq!(s.resume("viewer", "b", 40), Err(NotHost));
        let mut resumed = s.resume("host", "b", 40).unwrap();
        assert_eq!(resumed.snapshot().playback.position_ms, 20);
        assert!(!resumed.snapshot().playback.playing);
        assert_eq!(resumed.snapshot().members.len(), 1);
        send(&mut resumed, "viewer", Join, 50);
        unchanged(&mut resumed, "viewer", old, 50, Err(WrongSession));
        assert_eq!(resumed.disconnect("host", "a", 0, 60), Err(WrongSession));
    }

    #[test]
    fn labels_use_a_unique_configured_dm_or_a_short_endpoint() {
        let peer = crate::Peer::new("me".into(), "1234567890".into());
        assert_eq!(peer_label(&peer), "12345678");
        let dm = |id: &str| crate::Chat {
            id: id.into(),
            name: id.into(),
            kind: crate::Kind::Dm,
        };
        let one = peer.with_chats(vec![dm("@Mira")]).unwrap();
        assert_eq!(peer_label(&one), "Mira");
        let many = one.with_chats(vec![dm("@Mira"), dm("@Lin")]).unwrap();
        assert_eq!(peer_label(&many), "12345678");
    }

    #[test]
    fn wire_inputs_and_snapshots_never_discard_fields() {
        let s = cinema("a");
        for command in [
            Join,
            Leave,
            Request,
            Cancel,
            Release,
            Reclaim,
            Play,
            Pause,
            Seek { position_ms: 9 },
            SetRate { rate_milli: 250 },
            grant("a"),
            Decline { member: "a".into() },
        ] {
            let input = s.snapshot().input("host", command);
            let mut wire = serde_json::to_value(&input).unwrap();
            assert_eq!(
                serde_json::from_value::<Input>(wire.clone()).unwrap(),
                input
            );
            wire["command"]["future"] = serde_json::json!(true);
            assert!(serde_json::from_value::<Input>(wire).is_err());
        }
        let mut wire = serde_json::to_value(s.snapshot().input("host", Play)).unwrap();
        wire["actor"] = serde_json::json!("viewer");
        assert!(serde_json::from_value::<Input>(wire).is_err());
        let mut snapshot = serde_json::to_value(s.snapshot()).unwrap();
        snapshot["members"]["host"]["future"] = serde_json::json!(true);
        assert!(serde_json::from_value::<Snapshot>(snapshot).is_err());
    }

    #[test]
    fn a_private_pause_uses_the_displayed_frame_and_rejoin_waits_for_the_player() {
        let mut s = cinema("a");
        let mut viewer = Viewer::default();
        send(&mut s, "host", Play, 0);
        let preview = s.snapshot();
        assert_eq!(preview.media_id, "media:42");
        assert_eq!(preview.title, "Alpine Light");
        assert_eq!(viewer.status(preview, "mira"), Status::Preview);
        assert_eq!(viewer.pause_for_me(preview, "mira", 2), Err(NotJoined));
        assert_eq!(preview.members.len(), 1);
        let anchor = Anchor {
            peer_ms: 767_900,
            local_ms: 30,
        };
        assert_eq!(
            anchor.playback_at(preview, 130).unwrap().position_ms,
            768_000
        );
        assert_eq!(anchor.playback_at(preview, 29), Err(Clock));
        send(&mut s, "mira", Join, 768_000);
        let joined = s.snapshot().clone();
        assert_eq!(viewer.status(&joined, "mira"), Status::Syncing);
        viewer.ready(&joined, "mira").unwrap();
        assert_eq!(viewer.status(&joined, "mira"), Status::InSync);
        let seek = joined.input("host", Seek { position_ms: 10 });
        viewer.pause_for_me(&joined, "mira", 767_951).unwrap();
        s.step("host", seek, 769_000).unwrap();
        viewer.pause_for_me(s.snapshot(), "mira", 0).unwrap();
        assert_eq!(
            viewer.status(s.snapshot(), "mira"),
            Status::PausedHere(767_951)
        );
        assert_eq!(
            anchor.playback_at(s.snapshot(), 1230).unwrap().position_ms,
            110
        );
        viewer.rejoin();
        viewer.ready(&joined, "mira").unwrap();
        assert_eq!(viewer.status(s.snapshot(), "mira"), Status::Syncing);
        viewer.ready(s.snapshot(), "mira").unwrap();
        viewer.ready(&joined, "mira").unwrap();
        assert_eq!(viewer.status(s.snapshot(), "mira"), Status::InSync);
        viewer.pause_for_me(s.snapshot(), "mira", 90).unwrap();
        send(&mut s, "mira", Leave, 770_000);
        assert_eq!(viewer.status(s.snapshot(), "mira"), Status::Preview);
        send(&mut s, "mira", Join, 770_000);
        assert_eq!(viewer.status(s.snapshot(), "mira"), Status::Syncing);
        send(&mut s, "host", Leave, 770_000);
        assert_eq!(viewer.status(s.snapshot(), "mira"), Status::Ended);
        assert_eq!(s.snapshot().state, State::Ended);
        assert!(s.snapshot().members.is_empty());
        assert!(!s.snapshot().playback_at(u64::MAX).unwrap().playing);
        let join = s.snapshot().input("mira", Join);
        unchanged(&mut s, "mira", join, 770_000, Err(Ended));
    }

    #[test]
    fn joins_requests_and_playback_can_cross_but_a_grant_requires_the_same_request() {
        let mut s = cinema("a");
        send(&mut s, "host", Play, 0);
        let initial = s.snapshot().clone();
        for actor in ["a", "b"] {
            assert_eq!(s.step(actor, initial.input(actor, Join), 1), Ok(true));
        }
        let joined = s.snapshot().clone();
        for actor in ["a", "b"] {
            assert_eq!(s.step(actor, joined.input(actor, Request), 2), Ok(true));
        }
        let seek = initial.input("host", Seek { position_ms: 70 });
        assert_eq!(s.step("host", seek.clone(), 3), Ok(true));
        unchanged(&mut s, "host", seek, 4, Ok(false));
        let pending = s.snapshot().clone();
        send(&mut s, "a", Cancel, 5);
        send(&mut s, "a", Request, 6);
        unchanged(
            &mut s,
            "host",
            pending.input("host", grant("a")),
            7,
            Ok(false),
        );
        send(&mut s, "host", Decline { member: "b".into() }, 8);
        unchanged(&mut s, "b", joined.input("b", Request), 8, Ok(false));
        assert!(!s.snapshot().members["b"].requesting);
        let pause = pending.sequenced("host", s.snapshot().members["host"].last_seq + 1, Pause);
        assert_eq!(s.step("host", pause, 10), Ok(true));
        assert_eq!(s.snapshot().playback.position_ms, 77);
        send(&mut s, "host", grant("a"), 11);
        assert!(s.snapshot().can_control("a"));
        let request = s.snapshot().input("a", Request);
        unchanged(&mut s, "a", request.clone(), 11, Ok(false));
        send(&mut s, "a", Release, 11);
        unchanged(&mut s, "a", request, 11, Ok(false));
        send(&mut s, "a", Request, 11);
        send(&mut s, "host", grant("a"), 11);
        let leave = joined.sequenced("a", s.snapshot().members["a"].last_seq + 1, Leave);
        assert_eq!(s.step("a", leave, 12), Ok(true));
        assert!(s.snapshot().can_control("host"));
        unchanged(&mut s, "a", initial.input("a", Join), 13, Ok(false));
    }

    #[test]
    fn failed_actions_are_atomic_and_preserve_speed_across_pause_seek_and_end() {
        let mut s = cinema("a");
        send(&mut s, "a", Join, 1);
        for (actor, command, error) in [
            ("b", Request, NotJoined),
            ("a", Reclaim, NotHost),
            ("a", Play, NotController),
            ("a", grant("a"), NotController),
            ("host", grant("a"), NoRequest),
            ("host", SetRate { rate_milli: 0 }, InvalidRate),
            ("host", SetRate { rate_milli: 249 }, InvalidRate),
            ("host", SetRate { rate_milli: 4001 }, InvalidRate),
            (
                "host",
                Seek {
                    position_ms: u64::MAX,
                },
                InvalidPosition,
            ),
        ] {
            let input = s.snapshot().input(actor, command);
            unchanged(&mut s, actor, input, 2, Err(error));
        }
        let play = s.snapshot().input("host", Play);
        unchanged(&mut s, "host", play, 0, Err(Clock));
        send(&mut s, "host", SetRate { rate_milli: 1500 }, 1);
        send(&mut s, "host", Play, 2);
        send(&mut s, "host", Pause, 12);
        assert_eq!(s.snapshot().playback_at(80).unwrap().position_ms, 15);
        send(
            &mut s,
            "host",
            Seek {
                position_ms: 1_689_997,
            },
            80,
        );
        send(&mut s, "host", Play, 90);
        assert_eq!(
            s.snapshot().playback_at(92).unwrap(),
            Playback {
                position_ms: 1_690_000,
                rate_milli: 1500,
                playing: false,
                as_of_ms: 92,
            }
        );
        send(&mut s, "host", Seek { position_ms: 1 }, 100);
        assert_eq!(s.snapshot().playback_at(u64::MAX).unwrap().position_ms, 1);
        assert_eq!(s.snapshot().playback.rate_milli, 1500);
    }

    #[hegel::test]
    fn old_grants_and_connections_never_act_on_a_later_visit(tc: TestCase) {
        let mut s = cinema("a");
        let mut other = cinema("b");
        let old = s.snapshot().input("host", Play);
        unchanged(&mut other, "host", old, 0, Err(WrongSession));
        send(&mut s, "a", Join, 0);
        send(&mut s, "a", Request, 0);
        send(&mut s, "host", grant("a"), 0);
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(2).max_value(8)) {
            let past = s.snapshot().clone();
            let instance = past.members["a"].instance;
            let disconnect = tc.draw(gs::booleans());
            if disconnect {
                assert_eq!(s.disconnect("a", "a", instance, 0), Ok(true));
                assert_eq!(s.disconnect("a", "a", instance, 0), Ok(false));
                send(&mut s, "a", Join, 0);
            } else if tc.draw(gs::booleans()) {
                send(&mut s, "a", Release, 0);
            } else {
                send(&mut s, "host", Reclaim, 0);
            }
            assert!(s.snapshot().can_control("host"));
            send(&mut s, "a", Request, 0);
            send(&mut s, "host", grant("a"), 0);
            let command = tc.draw(gs::sampled_from(&[
                Play,
                Release,
                Pause,
                Seek { position_ms: 42 },
            ]));
            let error = if disconnect {
                StaleMembership
            } else {
                StaleGrant
            };
            unchanged(&mut s, "a", past.input("a", command), 0, Err(error));
            if disconnect {
                let before = s.clone();
                assert_eq!(s.disconnect("a", "a", instance, 0), Err(StaleMembership));
                assert_eq!(s, before);
            }
        }
    }

    #[hegel::test]
    fn multi_party_actions_and_replays_preserve_authority(tc: TestCase) {
        let mut s = cinema("a");
        for actor in ["a", "b"] {
            send(&mut s, actor, Join, 0);
        }
        let mut history = Vec::new();
        let mut now = 0;
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(12).max_value(40)) {
            now += tc.draw(gs::integers::<u64>().max_value(100));
            let before = s.clone();
            let old = before.snapshot();
            let actor = tc.draw(gs::sampled_from(&["host", "a", "b", "c"]));
            let mut actions = vec![Play, Pause, Seek { position_ms: now }, Request];
            if !old.members.contains_key(actor) {
                actions = vec![Join];
            } else if old.can_control(actor) {
                actions.push(Release);
                for (member, m) in &old.members {
                    if m.requesting {
                        actions.extend([
                            grant(member),
                            Decline {
                                member: member.clone(),
                            },
                        ]);
                    }
                }
            } else if actor == "host" {
                actions.push(Reclaim);
            } else {
                actions.extend([Request, Cancel, Leave]);
            }
            let input = old.input(actor, tc.draw(gs::sampled_from(&actions)));
            history.push((actor, input.clone()));
            let (actor, input) = if tc.draw(gs::booleans()) {
                tc.draw(gs::sampled_from(&history))
            } else {
                (actor, input)
            };
            let result = s.step(actor, input.clone(), now);
            if result != Ok(true) {
                assert_eq!(s, before);
                continue;
            }
            let new = s.snapshot();
            assert_eq!(new.revision, old.revision + 1);
            assert!(new.members.contains_key("host"));
            let controllers: Vec<_> = new
                .members
                .iter()
                .filter(|(name, _)| new.can_control(name))
                .collect();
            assert_eq!(controllers.len(), 1);
            assert!(!controllers[0].1.requesting);
            if old.state != new.state {
                assert!(old.can_control(actor) || actor == old.host);
                assert_eq!(new.grant, old.grant + 1);
            }
            if old.playback != new.playback {
                assert!(old.can_control(actor));
                assert_eq!(input.grant, old.grant);
                assert_eq!(input.instance, Some(old.members[actor].instance));
                assert!(matches!(input.command, Play | Pause | Seek { .. }));
            }
            unchanged(&mut s, actor, input, now + 1, Ok(false));
        }
    }

    #[hegel::test]
    fn projection_uses_elapsed_time_without_clock_origin_rounding_or_overflow(tc: TestCase) {
        let rate_milli = tc.draw(gs::integers::<u32>().min_value(250).max_value(4000));
        let elapsed = tc.draw(gs::integers::<u64>().min_value(2));
        let mut s = Session::new("a", "host", "id", "Title", u64::MAX, 0).unwrap();
        if rate_milli != 1000 {
            send(&mut s, "host", SetRate { rate_milli }, 0);
        }
        send(&mut s, "host", Play, 0);
        send(&mut s, "mira", Join, 1);
        send(&mut s, "mira", Request, 2);
        send(&mut s, "host", grant("mira"), 2);
        let anchor = Anchor {
            peer_ms: 2,
            local_ms: 0,
        };
        let p = anchor.playback_at(s.snapshot(), elapsed - 2).unwrap();
        let rate = u64::from(rate_milli);
        let expected = (elapsed / 1000)
            .saturating_mul(rate)
            .saturating_add((elapsed % 1000) * rate / 1000);
        assert_eq!(p.position_ms, expected);
        assert_eq!(p.playing, expected != u64::MAX);
        assert_eq!(p.as_of_ms, elapsed - 2);
        send(&mut s, "mira", Seek { position_ms: 1 }, elapsed);
        assert_eq!(s.snapshot().playback_at(elapsed).unwrap().position_ms, 1);
    }
}
