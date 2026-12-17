//! The wire values here are untrusted, including local copies read back
//! from gossip. Only the room can turn them into tenures or contact sides.
use super::*;
use data_encoding::{BASE64, HEXLOWER};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};

pub(super) const JOIN: &str = "voiceJoin";
pub(super) const PROPOSE: &str = "voiceProposal";
pub(super) const CONFIRM: &str = "voiceConfirm";
pub(super) const ABANDON: &str = "voiceAbandon";
pub(super) const LEAVE: &str = "voiceLeave";
pub(super) const CONTACT: &str = "voiceContact";
pub(super) const MOVE: &str = "voiceMove";
pub(super) const RETIRE: &str = "voiceRetire";
pub(super) const ACCEPT: &str = "voiceAccept";

#[derive(Clone)]
pub struct Record {
    pub author: Author,
    pub wire: Arc<[u8]>,
}

// Only the untrusted envelope crosses this boundary. In particular,
// deserialization cannot create Evidence, an authenticated ID or a seat.
#[derive(Serialize, Deserialize)]
struct Envelope {
    revision: String,
    device: String,
    data: String,
}

impl Serialize for Record {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.wire.is_empty() || self.wire.len() > MAX_RECORD {
            return Err(ser::Error::custom("invalid voice record size"));
        }
        Envelope {
            revision: HEXLOWER.encode(&self.author.revision),
            device: HEXLOWER.encode(&self.author.device),
            data: BASE64.encode(&self.wire),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let envelope = Envelope::deserialize(d)?;
        let hint = |text: &str| -> Result<Id, D::Error> {
            let mut id = [0; 32];
            if text.len() != 64 || HEXLOWER.decode_mut(text.as_bytes(), &mut id).is_err() {
                return Err(de::Error::custom("invalid voice author"));
            }
            Ok(id)
        };
        if envelope.data.is_empty() || envelope.data.len() > BASE64.encode_len(MAX_RECORD) {
            return Err(de::Error::custom("invalid voice record size"));
        }
        let wire = BASE64
            .decode(envelope.data.as_bytes())
            .map_err(de::Error::custom)?;
        if wire.len() > MAX_RECORD {
            return Err(de::Error::custom("oversized voice record"));
        }
        Ok(Self {
            author: Author {
                revision: hint(&envelope.revision)?,
                device: hint(&envelope.device)?,
            },
            wire: wire.into(),
        })
    }
}

#[derive(Clone)]
pub enum Update {
    Admission {
        request: Record,
        proposal: Record,
        confirmation: Record,
    },
    Withdrawal(Record),
    Contact(Record),
    Opaque(Record),
    Retirement(Record),
    Replacement {
        retirement: Record,
        acceptance: Record,
    },
}

pub(super) struct Checked {
    pub id: Id,
    pub author: Author,
    pub account: Id,
    pub body: Vec<Value>,
}

impl Author {
    pub(super) fn of(seat: &Seat) -> Self {
        Self {
            revision: seat.grant().account,
            device: seat.grant().device,
        }
    }
}

impl Record {
    pub fn verified_id(&self, roster: &Roster) -> Result<Id, Error> {
        Ok(self.authenticate(roster)?.id())
    }

    pub(super) fn authenticate<'a>(
        &'a self,
        roster: &Roster,
    ) -> Result<signed::Verified<'a>, Error> {
        if self.wire.len() > MAX_RECORD {
            return Err(Error::TooLarge);
        }
        let signer = roster
            .certified_signer(&self.author.revision, &self.author.device)
            .ok_or(Error::MissingControls)?;
        signed::verify(&self.wire, &[signer], &[]).map_err(|_| Error::Invalid)
    }

    pub(super) fn sign(
        root: Id,
        kind: &str,
        seat: &Seat,
        key: &SigningKey,
        body: Vec<Value>,
    ) -> Result<Self, Error> {
        if seat.grant().signing_key != key.verifying_key().to_bytes() {
            return Err(Error::Ineligible);
        }
        let fields = [bytes(&root), Array(body), Array(vec![]), Map(vec![])];
        let wire = signed::sign(kind, &fields, &[key]).map_err(|_| Error::Invalid)?;
        if wire.len() > MAX_RECORD {
            return Err(Error::TooLarge);
        }
        Ok(Self {
            author: Author::of(seat),
            wire: wire.into(),
        })
    }

    pub(super) fn check(&self, roster: &Roster, root: Id, kind: &str) -> Result<Checked, Error> {
        let record = self.authenticate(roster)?;
        let [scope, Array(body), _, _] = record.fields().ok_or(Error::Unsupported)? else {
            return Err(Error::Invalid);
        };
        if record.kind() != kind || id(scope)? != root {
            return Err(Error::Invalid);
        }
        Ok(Checked {
            id: record.id(),
            author: self.author,
            account: roster
                .stable_account(&self.author.revision)
                .ok_or(Error::MissingControls)?,
            body: body.clone(),
        })
    }
}

#[derive(Clone)]
pub(super) struct Claim {
    pub seat: Seat,
    pub ordinal: u64,
    pub departures: Prefix,
}

impl Checked {
    pub fn requested_seat(
        &self,
        room: &Room,
        view: &Roster,
        supplied: Option<Prefix>,
    ) -> Result<Claim, Error> {
        let [raw, tip, departures] = &self.body[..] else {
            return Err(Error::Invalid);
        };
        if id(tip)? != view.tip() {
            return Err(Error::Reconcile);
        }
        let (seat, ordinal) = parse_seat(view, raw)?;
        self.by(&seat)?;
        let departures = room.parse_prefix(view, &seat, departures, supplied)?;
        Ok(Claim {
            seat,
            ordinal,
            departures,
        })
    }

    pub fn by(&self, seat: &Seat) -> Result<(), Error> {
        if self.author != Author::of(seat) || self.account != seat.account() {
            return Err(Error::Ineligible);
        }
        Ok(())
    }

    pub fn reference(&self) -> Result<Id, Error> {
        let [field] = &self.body[..] else {
            return Err(Error::Invalid);
        };
        id(field)
    }
}

pub(super) fn parse_seat(roster: &Roster, value: &Value) -> Result<(Seat, u64), Error> {
    let Array(raw) = value else {
        return Err(Error::Invalid);
    };
    let [_, endpoint, _, _, _, _, incarnation, Unsigned(ordinal)] = &raw[..] else {
        return Err(Error::Invalid);
    };
    let seat = Seat::current(roster, id(endpoint)?, id(incarnation)?).ok_or(Error::Ineligible)?;
    if *ordinal == 0 || seat_fields(&seat, *ordinal) != *value {
        return Err(Error::Invalid);
    }
    Ok((seat, *ordinal))
}
