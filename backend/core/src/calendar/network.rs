//! General calendar, rebuilt from the channel's currently visible records.
//! Only the channel authenticates authors and decides which records to include.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use data_encoding::HEXLOWER;
use serde::{Deserialize, Deserializer, Serialize, de::IntoDeserializer};
use serde_json::{Value, json};

use super::{
    Action, Details, Error, Fields, MAX_EVENTS_PER_WRITER, PublishedResponse, Response, Schedule,
    valid_id,
};
use crate::{GENERAL_CHAT, history::Id};

#[cfg(test)]
mod tests;

const MAX_ALTERNATIVES: usize = 8;
const MAX_REVISION: u64 = 256;
const MAX_SERIAL: u64 = 1024;

/// The verified General event ID and author's stable account are trusted.
/// The calendar body is not.
#[derive(Clone)]
pub struct Record {
    pub event: Id,
    pub account: Id,
    pub body: Vec<u8>,
}

// General is implicit. A reference names the precise signed schedule that
// was displayed, not just a user-chosen key or a revision shared by forks.
#[derive(Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Operation {
    Schedule {
        id: String,
        details: Schedule,
        #[serde(flatten)]
        fields: Fields,
    },
    Change {
        schedule_id: String,
        revision: u64,
        change: Change,
        #[serde(default, skip_serializing_if = "Resolutions::is_absent")]
        resolves: Resolutions,
        #[serde(flatten)]
        fields: Fields,
    },
    Answer {
        schedule_id: String,
        revision: u64,
        serial: u64,
        #[serde(deserialize_with = "response_label")]
        response: PublishedResponse,
        #[serde(flatten)]
        fields: Fields,
    },
}

type Contribution = (Id, Id, Operation);

// Cancellations win. Lowest verified event ID breaks ties, including
// answers at the same serial on different devices.
fn selection_order((event, _, op): &Contribution) -> (bool, Id) {
    let cancel = matches!(op, Operation::Change { change, .. } if change.cancelled());
    (!cancel, *event)
}

fn response_label<'de, D: Deserializer<'de>>(input: D) -> Result<PublishedResponse, D::Error> {
    PublishedResponse::deserialize(String::deserialize(input)?.into_deserializer())
}

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
enum Change {
    Edit { edit: Schedule },
    Label(String),
    Other(Fields),
}

impl Change {
    fn cancelled(&self) -> bool {
        matches!(self, Self::Label(name) if name == "cancel")
    }

    fn valid(&self) -> bool {
        match self {
            Self::Edit { edit } => valid_schedule(edit),
            Self::Label(name) => name != "edit" && valid_id(name),
            // A future externally tagged variant has exactly one new name.
            // Never reinterpret a malformed edit or {"cancel":null} as one.
            Self::Other(fields) => {
                fields.0.len() == 1
                    && valid_fields(fields)
                    && fields
                        .0
                        .keys()
                        .all(|name| valid_id(name) && !matches!(name.as_str(), "edit" | "cancel"))
            }
        }
    }
}

// The signed history retains the original bytes, including extensions. A
// projection can't safely interpret a schedule with unfamiliar semantics.
// Reject misplaced authority, reference and variant fields as malformed.
fn valid_fields(fields: &Fields) -> bool {
    !fields.0.keys().any(|key| {
        matches!(
            key.as_str(),
            "account"
                | "schedule_id"
                | "change"
                | "resolves"
                | "details"
                | "serial"
                | "response"
                | "attendees"
                | "cancelled"
                | "rsvp"
        )
    })
}

fn valid_schedule(schedule: &Schedule) -> bool {
    schedule.details.validate().is_ok() && valid_fields(&schedule.fields)
}

fn valid_reference(id: &str) -> bool {
    id.len() == 64 && HEXLOWER.decode(id.as_bytes()).is_ok()
}

// Older readers see the field as an extension. A malformed list (including
// explicit null) must likewise make the change opaque, not remove it from
// selection and expose a different winner.
#[derive(Default, Deserialize, Serialize)]
#[serde(untagged)]
enum Resolutions {
    Ids(#[serde(deserialize_with = "resolutions")] Vec<String>),
    Unsupported(Value),
    #[default]
    Absent,
}

impl Resolutions {
    fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

fn resolutions<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<String>, D::Error> {
    let ids = Vec::<String>::deserialize(input)?;
    if !(1..=MAX_ALTERNATIVES).contains(&ids.len())
        || ids
            .iter()
            .enumerate()
            .any(|(i, id)| !valid_reference(id) || ids[..i].contains(id))
    {
        return Err(serde::de::Error::custom("invalid calendar resolutions"));
    }
    Ok(ids)
}

impl Operation {
    fn valid(&self) -> bool {
        match self {
            Self::Schedule {
                id,
                details,
                fields,
            } => valid_id(id) && valid_schedule(details) && valid_fields(fields),
            Self::Change {
                schedule_id,
                revision,
                change,
                fields,
                ..
            } => {
                (1..MAX_REVISION).contains(revision)
                    && valid_reference(schedule_id)
                    && valid_fields(fields)
                    && change.valid()
            }
            Self::Answer {
                schedule_id,
                revision,
                serial,
                response,
                fields,
            } => {
                (1..=MAX_REVISION).contains(revision)
                    && (1..=MAX_SERIAL).contains(serial)
                    && valid_reference(schedule_id)
                    && valid_fields(fields)
                    && !matches!(response, PublishedResponse::Unknown(s) if !valid_id(s))
            }
        }
    }
}

struct Version {
    schedule_id: String,
    revision: u64,
    cancelled: bool,
    details: Option<Details>,
}

impl Version {
    // Equal proposals by two devices still have different event IDs.
    // Only a fully understood schedule can be compared this way.
    fn same_proposal(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.cancelled == other.cancelled
            && self.details.is_some()
            && self.details == other.details
    }

    fn row(&self, meeting: &Meeting, local: Id) -> Value {
        let mut row = json!({
            "chat":GENERAL_CHAT, "id":meeting.id, "schedule_id":self.schedule_id,
            "organizer":HEXLOWER.encode(&meeting.organizer), "mine":meeting.organizer == local,
            "revision":self.revision, "cancelled":self.cancelled,
            "controls":[], "attendees":[], "rsvp":null,
        });
        if let Some(d) = &self.details {
            row["title"] = json!(d.title);
            row["description"] = json!(d.description);
            if d.all_day {
                row["all_day"] = true.into();
                row["start_date_ms"] = d.start_ms.into();
                row["end_date_ms"] = d.end_ms.into();
            } else {
                row["start_ms"] = d.start_ms.into();
                row["end_ms"] = d.end_ms.into();
            }
        } else {
            row["unsupported"] = true.into();
        }
        row
    }
}

struct Meeting {
    organizer: Id,
    id: String,
    current: Version,
    twins: Vec<String>,
    alternatives: Vec<Version>,
    omitted: usize,
    answers: BTreeMap<Id, (u64, Option<Response>)>,
    retired: BTreeSet<Id>,
}

impl Meeting {
    fn can_publish(&self, local: Id, resolving_cancel: bool) -> Result<(), Error> {
        if self.current.cancelled && !(self.organizer == local && resolving_cancel) {
            return Err(Error::Cancelled);
        }
        if self.current.details.is_none() {
            return Err(Error::Unsupported);
        }
        if self.organizer == local {
            if self.current.revision >= MAX_REVISION {
                return Err(Error::Exhausted);
            }
        } else if let Some((serial, response)) = self.answers.get(&local) {
            if response.is_none() {
                return Err(Error::Unsupported);
            }
            if *serial >= MAX_SERIAL {
                return Err(Error::Exhausted);
            }
        }
        Ok(())
    }

    // Collapse equivalent rows and bound the display only after replay. A
    // late sibling may displace a cited ID or share its proposal, but the
    // organizer's change can only have resolved that exact ID.
    fn finish_alternatives(&mut self) {
        for version in std::mem::take(&mut self.alternatives) {
            if self.alternatives.iter().any(|v| v.same_proposal(&version)) {
                continue;
            }
            if self.alternatives.len() < MAX_ALTERNATIVES {
                self.alternatives.push(version);
            } else {
                self.omitted += 1;
            }
        }
    }

    // Pool answers to identical siblings, never edits or cancellations.
    fn take_children(
        &mut self,
        children: &mut BTreeMap<String, Vec<Contribution>>,
    ) -> Option<Vec<Contribution>> {
        if self.twins.is_empty() {
            return children.remove(&self.current.schedule_id);
        }
        let mut group = children
            .remove(&self.current.schedule_id)
            .unwrap_or_default();
        for twin in std::mem::take(&mut self.twins) {
            if let Some(records) = children.remove(&twin) {
                group.extend(
                    records
                        .into_iter()
                        .filter(|(_, _, op)| matches!(op, Operation::Answer { .. })),
                );
            }
        }
        group.sort_unstable_by_key(selection_order);
        (!group.is_empty()).then_some(group)
    }

    // Inspect all siblings against the same parent. Only the winner can
    // retire answers or supply a parent for the next round.
    fn advance(&mut self, children: Vec<Contribution>) {
        let mut winner = None;
        for (event, account, op) in children {
            match op {
                Operation::Change {
                    revision,
                    change,
                    resolves,
                    fields,
                    ..
                } if account == self.organizer && revision == self.current.revision => {
                    let cancelled = change.cancelled();
                    let details = match change {
                        _ if !fields.is_empty()
                            || matches!(resolves, Resolutions::Unsupported(_)) =>
                        {
                            None
                        }
                        _ if cancelled => self.current.details.clone(),
                        Change::Edit { edit } if edit.fields.is_empty() => Some(edit.details),
                        _ => None,
                    };
                    // A tombstone can only advance to acknowledge forks.
                    // Replaying the signed chain need not see every cited
                    // sibling yet, but must understand the cancellation.
                    if self.current.cancelled
                        && !(cancelled
                            && details.is_some()
                            && matches!(resolves, Resolutions::Ids(_)))
                    {
                        continue;
                    }
                    let version = Version {
                        schedule_id: HEXLOWER.encode(&event),
                        revision: revision + 1,
                        cancelled,
                        details,
                    };
                    match &winner {
                        None => {
                            // The first eligible child wins. At this point
                            // only alternatives of its parent and ancestors
                            // are present, never its own concurrent siblings.
                            if let Resolutions::Ids(ids) = resolves
                                && version.details.is_some()
                            {
                                self.alternatives.retain(|v| {
                                    v.details.is_none() || !ids.contains(&v.schedule_id)
                                });
                            }
                            winner = Some(version);
                        }
                        Some(first) if version.same_proposal(first) => {
                            if !cancelled {
                                self.twins.push(version.schedule_id);
                            }
                        }
                        Some(_) => self.alternatives.push(version),
                    }
                }
                Operation::Answer {
                    revision,
                    serial,
                    response,
                    fields,
                    ..
                } if account != self.organizer
                    && !self.current.cancelled
                    && revision == self.current.revision
                    && self.current.details.is_some()
                    && self
                        .answers
                        .get(&account)
                        .is_none_or(|(old, _)| serial > *old) =>
                {
                    let response = match response {
                        PublishedResponse::Known(response) if fields.is_empty() => Some(response),
                        _ => None,
                    };
                    self.answers.insert(account, (serial, response));
                }
                _ => {}
            }
        }
        if let Some(version) = winner {
            if version.cancelled {
                self.retired.clear();
            } else {
                self.retired.extend(self.answers.keys().copied());
            }
            self.answers.clear();
            self.current = version;
        }
    }

    fn row(&self, local: Id, editable: bool) -> Value {
        let mut row = self.current.row(self, local);
        let resolving_cancel =
            self.current.cancelled && self.alternatives.iter().any(|v| v.details.is_some());
        if editable && self.can_publish(local, resolving_cancel).is_ok() {
            row["controls"] = if self.current.cancelled {
                json!(["cancel"])
            } else if self.organizer == local {
                json!(["edit", "cancel"])
            } else {
                json!(["rsvp"])
            };
        }
        let attendees = self.answers.iter().filter_map(|(account, (_, response))| {
            response
                .map(|response| json!({"account":HEXLOWER.encode(account), "response":response}))
        });
        row["attendees"] = Value::Array(attendees.collect());
        match self.answers.get(&local) {
            Some((_, Some(response))) => row["rsvp"] = json!(response),
            Some((_, None)) => row["rsvp_unsupported"] = true.into(),
            None if self.retired.contains(&local) && self.current.details.is_some() => {
                row["rsvp_reset"] = true.into();
            }
            None => {}
        }
        if !self.alternatives.is_empty() {
            row["disputed"] = true.into();
            let alternatives = self.alternatives.iter().map(|v| v.row(self, local));
            row["alternatives"] = Value::Array(alternatives.collect());
            if self.omitted > 0 {
                row["alternatives_omitted"] = self.omitted.into();
            }
        }
        row
    }
}

/// Keyed by the lowercase event ID of each current schedule or tombstone.
#[derive(Default)]
pub struct Agenda {
    meetings: BTreeMap<String, Meeting>,
}

impl Agenda {
    /// Index children by exact signed parent. Walk only the winning chain
    /// of each accepted key. Reproject when the visible history changes.
    pub fn project(records: impl IntoIterator<Item = Record>) -> Self {
        let mut operations: Vec<_> = records
            .into_iter()
            .filter_map(|record| {
                let op: Operation = serde_json::from_slice(&record.body).ok()?;
                op.valid().then_some((record.event, record.account, op))
            })
            .collect();
        operations.sort_unstable_by_key(selection_order);
        operations.dedup_by_key(|(event, _, _)| *event);
        let mut roots = BTreeMap::<Id, BTreeMap<String, Meeting>>::new();
        let mut children = BTreeMap::<String, Vec<_>>::new();
        for (event, account, op) in operations {
            match op {
                Operation::Schedule {
                    id,
                    details,
                    fields,
                } => {
                    let version = Version {
                        schedule_id: HEXLOWER.encode(&event),
                        revision: 1,
                        cancelled: false,
                        details: (fields.is_empty() && details.fields.is_empty())
                            .then_some(details.details),
                    };
                    let keys = roots.entry(account).or_default();
                    let full = keys.len() >= MAX_EVENTS_PER_WRITER;
                    match keys.entry(id.clone()) {
                        Entry::Occupied(mut entry) => {
                            let meeting = entry.get_mut();
                            if meeting.current.same_proposal(&version) {
                                meeting.twins.push(version.schedule_id);
                            } else {
                                meeting.alternatives.push(version);
                            }
                        }
                        Entry::Vacant(entry) if !full => {
                            entry.insert(Meeting {
                                organizer: account,
                                id,
                                current: version,
                                twins: Vec::new(),
                                alternatives: Vec::new(),
                                omitted: 0,
                                answers: BTreeMap::new(),
                                retired: BTreeSet::new(),
                            });
                        }
                        Entry::Vacant(_) => {}
                    }
                }
                Operation::Change {
                    ref schedule_id, ..
                }
                | Operation::Answer {
                    ref schedule_id, ..
                } => {
                    children
                        .entry(schedule_id.clone())
                        .or_default()
                        .push((event, account, op));
                }
            }
        }
        let mut meetings = BTreeMap::new();
        for mut meeting in roots.into_values().flat_map(BTreeMap::into_values) {
            while let Some(group) = meeting.take_children(&mut children) {
                meeting.advance(group);
            }
            meeting.finish_alternatives();
            meetings.insert(meeting.current.schedule_id.clone(), meeting);
        }
        Self { meetings }
    }

    /// Prepare a body for signing. A matching retry of an initial schedule
    /// needs no new event. Only committed channel records change the view.
    pub fn prepare(&self, local: Id, mut action: Value) -> Result<Option<Vec<u8>>, Error> {
        // Serde also accepts a unit enum as {"going":null}. The public
        // command vocabulary permits only a response string.
        if action.get("response").is_some_and(|v| !v.is_string()) {
            return Err(Error::InvalidReply);
        }
        let fields = action.as_object_mut().ok_or(Error::InvalidEvent)?;
        let target = fields.remove("schedule_id");
        let resolves = fields.remove("resolves");
        let action: Action = serde_json::from_value(action).map_err(|_| Error::InvalidEvent)?;
        let resolves = match resolves {
            Some(value) if matches!(action, Action::Edit { .. } | Action::Cancel { .. }) => {
                let mut ids = resolutions(value).map_err(|_| Error::InvalidEvent)?;
                ids.sort_unstable();
                Resolutions::Ids(ids)
            }
            Some(_) => return Err(Error::InvalidEvent),
            None => Resolutions::Absent,
        };
        let resolving_cancel = matches!(action, Action::Cancel { .. }) && !resolves.is_absent();
        let current = |chat: &str, id: &str, revision: u64, mine: bool| {
            if chat != GENERAL_CHAT {
                return Err(Error::NotAllowed);
            }
            let Some(Value::String(schedule_id)) = target.as_ref() else {
                return Err(Error::InvalidEvent);
            };
            if !valid_reference(schedule_id) {
                return Err(Error::InvalidEvent);
            }
            let Some(meeting) = self.meetings.get(schedule_id) else {
                return Err(if self.meetings.values().any(|m| m.id == id) {
                    Error::StaleRevision
                } else {
                    Error::UnknownEvent
                });
            };
            if meeting.id != id {
                return Err(Error::UnknownEvent);
            }
            if (meeting.organizer == local) != mine {
                return Err(Error::NotAllowed);
            }
            if meeting.current.revision != revision {
                return Err(Error::StaleRevision);
            }
            meeting.can_publish(local, resolving_cancel)?;
            if let Resolutions::Ids(ids) = &resolves {
                for id in ids {
                    let Some(version) = meeting.alternatives.iter().find(|v| &v.schedule_id == id)
                    else {
                        return Err(Error::StaleRevision);
                    };
                    if version.details.is_none() {
                        return Err(Error::Unsupported);
                    }
                }
            }
            Ok((schedule_id.clone(), meeting))
        };
        let op = match action {
            Action::Create { chat, id, details } => {
                if chat != GENERAL_CHAT {
                    return Err(Error::NotAllowed);
                }
                if target.is_some() || !valid_id(&id) {
                    return Err(Error::InvalidEvent);
                }
                details.validate()?;
                let mine = self.meetings.values().filter(|m| m.organizer == local);
                if let Some(old) = mine.clone().find(|m| m.id == id) {
                    return if old.current.revision == 1
                        && old.current.details.as_ref() == Some(&details)
                    {
                        Ok(None)
                    } else {
                        Err(Error::Conflict)
                    };
                }
                if mine.count() >= MAX_EVENTS_PER_WRITER {
                    return Err(Error::CalendarFull);
                }
                Operation::Schedule {
                    id,
                    details: Schedule {
                        details,
                        fields: Fields::default(),
                    },
                    fields: Fields::default(),
                }
            }
            Action::Edit {
                chat,
                id,
                revision,
                details,
            } => {
                let (schedule_id, _) = current(&chat, &id, revision, true)?;
                details.validate()?;
                Operation::Change {
                    schedule_id,
                    revision,
                    resolves,
                    change: Change::Edit {
                        edit: Schedule {
                            details,
                            fields: Fields::default(),
                        },
                    },
                    fields: Fields::default(),
                }
            }
            Action::Cancel { chat, id, revision } => {
                let (schedule_id, _) = current(&chat, &id, revision, true)?;
                Operation::Change {
                    schedule_id,
                    revision,
                    change: Change::Label("cancel".into()),
                    resolves,
                    fields: Fields::default(),
                }
            }
            Action::Rsvp {
                chat,
                id,
                revision,
                response,
            } => {
                let (schedule_id, meeting) = current(&chat, &id, revision, false)?;
                let serial = meeting.answers.get(&local).map_or(1, |(n, _)| n + 1);
                Operation::Answer {
                    schedule_id,
                    revision,
                    serial,
                    response: PublishedResponse::Known(response),
                    fields: Fields::default(),
                }
            }
        };
        serde_json::to_vec(&op)
            .map(Some)
            .map_err(|_| Error::InvalidEvent)
    }

    pub fn rows(&self, local: Id, editable: bool) -> Vec<Value> {
        let mut rows: Vec<_> = self.meetings.values().collect();
        rows.sort_unstable_by_key(|m| {
            (
                m.current.details.as_ref().map(|d| d.start_ms),
                m.organizer,
                &m.id,
            )
        });
        rows.into_iter().map(|m| m.row(local, editable)).collect()
    }
}
