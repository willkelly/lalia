//! Durable calendar for one paired profile. Publish a candidate before
//! returning its send effects; reconnect only replays local authorship.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt, io,
    path::Path,
};

use crate::{Peer, publication};
pub use lalia_core::calendar::Message;
use lalia_core::calendar::{self as core, State};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    InvalidCommand,
    Storage,
    Reopen,
    #[serde(untagged)]
    Core(core::Error),
}

impl From<core::Error> for Error {
    fn from(error: core::Error) -> Self {
        Self::Core(error)
    }
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(json!(self).as_str().ok_or(fmt::Error)?)
    }
}

impl std::error::Error for Error {}

pub type Effects = publication::Effects<Message, Error>;

pub struct Coordinator {
    state: State,
    store: publication::Store,
    // At most one saved answer per remote invitation on this connection.
    waiting: BTreeMap<(String, String), Message>,
}

impl Coordinator {
    pub fn open(dir: &Path, peer: Peer, local: &str, remote: &str) -> Result<Self, Error> {
        let mut state = State::new(peer, local, remote)?;
        let (store, bytes) = publication::Store::open(dir, "calendar", "state", local, remote)?;
        if let Some(bytes) = bytes {
            let (checksum, saved) = bytes
                .split_at_checked(32)
                .ok_or(core::Error::InvalidSnapshot)?;
            if checksum != blake3::hash(saved).as_bytes() {
                return Err(core::Error::InvalidSnapshot.into());
            }
            state.restore(saved)?;
        }
        let mut coordinator = Self {
            state,
            store,
            waiting: BTreeMap::new(),
        };
        // The first offline snapshot must not imply the saved invitation
        // has already been confirmed on a new connection.
        coordinator.prepare_replay();
        Ok(coordinator)
    }

    fn ready(&self) -> Result<(), Error> {
        if self.store.uncertain {
            return Err(Error::Reopen);
        }
        Ok(())
    }

    fn commit(&mut self, state: State) -> Result<(), Error> {
        let bytes = state.save()?;
        self.store
            .commit(&[blake3::hash(&bytes).as_bytes(), &bytes[..]])
            .map_err(|_| {
                if self.store.uncertain {
                    Error::Reopen
                } else {
                    Error::Storage
                }
            })?;
        self.state = state;
        Ok(())
    }

    pub fn line(&mut self, line: &[u8]) -> Option<Effects> {
        self.command(serde_json::from_slice(line).ok()?)
    }

    pub fn command(&mut self, mut value: Value) -> Option<Effects> {
        if value["op"] != "calendar" {
            return None;
        }
        let seq = value["seq"].as_u64();
        let mut effects = Effects::result(self.ready().and_then(|()| {
            if seq.is_none() && !value["seq"].is_null() {
                return Err(Error::InvalidCommand);
            }
            let action = serde_json::from_value(value["action"].take())
                .map_err(|_| Error::InvalidCommand)?;
            let mut state = self.state.clone();
            let Some(message) = state.command(action)? else {
                return Ok(vec![]);
            };
            self.commit(state)?;
            if let Message::Rsvp { chat, id, .. } = &message {
                self.waiting.remove(&(chat.clone(), id.clone()));
            }
            Ok(vec![message])
        }));
        effects.seq = seq;
        Some(effects)
    }

    pub fn receive(&mut self, authenticated: &str, message: Message) -> Effects {
        let invitation = match &message {
            Message::Event(e) => Some(((e.chat.clone(), e.id.clone()), e.revision)),
            Message::Rsvp { .. } => None,
        };
        let mut effects = Effects::received(self.ready().and_then(|()| {
            let mut state = self.state.clone();
            let changed = state.receive(authenticated, message)?;
            if changed {
                self.commit(state)?;
            }
            Ok(changed)
        }));
        if effects.error.is_none()
            && let Some((key, revision)) = invitation
            && let Entry::Occupied(answer) = self.waiting.entry(key)
        {
            if effects.changed {
                // A replacement (including cancellation) retired the answer.
                answer.remove();
            } else if matches!(answer.get(), Message::Rsvp { revision: r, .. } if *r == revision) {
                // Equal revision and no conflict means the identical event.
                effects.send.push(answer.remove());
                // No disk write, but the client must clear rsvp_waiting.
                effects.changed = true;
            }
        }
        effects
    }

    pub fn connected(&mut self) -> Effects {
        Effects::result(self.ready().map(|()| self.prepare_replay()))
    }

    fn prepare_replay(&mut self) -> Vec<Message> {
        // Let the organizer replay first. An edit while disconnected must
        // not race a blind retry of an obsolete answer, even after restart.
        self.waiting.clear();
        let mut events = vec![];
        for message in self.state.replay() {
            match &message {
                Message::Event(_) => events.push(message),
                Message::Rsvp { chat, id, .. } => {
                    self.waiting.insert((chat.clone(), id.clone()), message);
                }
            }
        }
        events
    }

    pub fn view(&self) -> Value {
        if self.store.uncertain {
            return Value::Null;
        }
        let mut rows: Vec<_> = self.state.rows().collect();
        rows.sort_unstable_by_key(|row| {
            let event = &row.event;
            (
                event.schedule.details.start_ms,
                &event.chat,
                &row.organizer,
                &event.id,
            )
        });
        Value::Array(
            rows.into_iter()
                .map(|row| {
                    let event = &row.event;
                    let details = &event.schedule.details;
                    let mine = self.state.mine(row);
                    let mut view = json!({
                        "chat":event.chat, "id":event.id, "organizer":row.organizer,
                        "mine":mine, "controls":self.state.controls(row),
                        "revision":event.revision, "cancelled":event.cancelled,
                        "title":details.title, "description":details.description,
                        "rsvp":null,
                    });
                    if row.rsvp_unsupported() {
                        view["rsvp_unsupported"] = true.into();
                    } else if !row.unsupported()
                        && let Some(answer) = &row.reply
                    {
                        view["rsvp"] = json!(answer.reply.response);
                    }
                    if row.rsvp_reset {
                        view["rsvp_reset"] = true.into();
                    }
                    if !mine
                        && self
                            .waiting
                            .contains_key(&(event.chat.clone(), event.id.clone()))
                    {
                        view["rsvp_waiting"] = true.into();
                    }
                    if row.unsupported() {
                        // Keep the key visible, without offering a schedule
                        // an older client might interpret as timed.
                        view["unsupported"] = true.into();
                    } else if details.all_day {
                        // Older apps ignore unknown flags. Don't give them
                        // instants they could display or edit as local times.
                        view["all_day"] = true.into();
                        view["start_date_ms"] = details.start_ms.into();
                        view["end_date_ms"] = details.end_ms.into();
                    } else {
                        view["start_ms"] = details.start_ms.into();
                        view["end_ms"] = details.end_ms.into();
                    }
                    view
                })
                .collect(),
        )
    }
}
