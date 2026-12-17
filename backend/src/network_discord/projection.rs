//! Retain the attribution and two dispute flags even when there is no
//! longer a live body. The storage driver owns locator authentication.
use super::*;
use lalia_core::signed;

pub(crate) type Locator = (i64, i64);

#[derive(PartialEq)]
pub(crate) struct Winner {
    pub origin: Vec<u8>,
    pub body: Option<Locator>,
    pub identity_disputed: bool,
    pub text_disputed: bool,
}

impl Winner {
    fn from_message<B>(message: &Message<B>, body: Option<Locator>) -> io::Result<Self> {
        if message.body.is_some() != body.is_some() {
            return Err(invalid());
        }
        Ok(Self {
            origin: signed::encode(&message.origin.field()).map_err(|_| invalid())?,
            body,
            identity_disputed: message.identity_disputed,
            text_disputed: message.text_disputed,
        })
    }

    fn decode(self) -> io::Result<Message<Locator>> {
        let origin = Origin::parse(&signed::decode(&self.origin).map_err(|_| invalid())?)?;
        if (self.body.is_some() && origin.author_id.is_none())
            || (self.body.is_none() && self.text_disputed)
        {
            return Err(invalid());
        }
        Ok(Message {
            origin,
            body: self.body,
            identity_disputed: self.identity_disputed,
            text_disputed: self.text_disputed,
        })
    }

    // The driver checks selection and policy separately. A deleted
    // position must not even request a page, including for attribution.
    pub(crate) fn resolve<'a>(
        self,
        key: Cursor,
        load: impl FnOnce(Locator) -> io::Result<&'a VerifiedPage>,
    ) -> io::Result<Resolved<'a>> {
        let message = self.decode()?;
        let body = match message.body {
            None => None,
            Some(at) => Some(load(at)?.body(key, at.1, &message.origin)?),
        };
        Ok(Resolved(Message {
            origin: message.origin,
            body,
            identity_disputed: message.identity_disputed,
            text_disputed: message.text_disputed,
        }))
    }
}

pub(crate) struct Resolved<'a>(Message<&'a Body>);

impl Resolved<'_> {
    pub(crate) fn live(&self) -> bool {
        self.0.body.is_some()
    }

    #[cfg(test)]
    pub(crate) fn view(&self, key: Cursor, collision: bool) -> Value {
        self.0.view(key, collision)
    }
}

impl VerifiedPage {
    pub(crate) fn unpack(roster: &Roster, payload: &[u8]) -> io::Result<Self> {
        claim(roster.pin().genesis, payload)?.verify(roster)
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.rows.iter().map(|(id, _)| *id)
    }

    pub(crate) fn update<'a>(
        &self,
        at: Locator,
        old: Option<Winner>,
        load: impl FnOnce(Locator) -> io::Result<&'a VerifiedPage>,
    ) -> io::Result<Winner> {
        let (id, incoming) = self.row(at.1)?;
        let next = Message {
            origin: incoming.origin.clone(),
            body: incoming.body.as_ref().map(|_| at),
            identity_disputed: false,
            text_disputed: false,
        };
        let Some(old) = old else {
            return Winner::from_message(&next, next.body);
        };
        let mut current = old.decode()?;
        let origin = current.origin.clone();
        current.merge(next, |&loc, _| {
            let prior = load(loc)?.body(self.channel.cursor(*id), loc.1, &origin)?;
            Ok(prior.compare(incoming.body.as_ref().ok_or_else(invalid)?))
        })?;
        Winner::from_message(&current, current.body)
    }

    fn body(&self, key: Cursor, index: i64, origin: &Origin) -> io::Result<&Body> {
        let (id, observed) = self.row(index)?;
        if self.channel.cursor(*id) != key || &observed.origin != origin {
            return Err(invalid());
        }
        observed.body.as_ref().ok_or_else(invalid)
    }

    fn row(&self, index: i64) -> io::Result<&(u64, Message)> {
        self.rows
            .get(usize::try_from(index).map_err(|_| invalid())?)
            .ok_or_else(invalid)
    }
}

/// Eager migration oracle. Record which input replaced the actual body,
/// independently of the SQL locator fold. Drop all bodies before writing.
#[derive(Default)]
pub(crate) struct Replay {
    mirror: Mirror,
    live: BTreeMap<Cursor, Locator>,
}

impl Replay {
    pub(crate) fn observe(&mut self, first: i64, page: VerifiedPage) -> io::Result<()> {
        self.mirror.apply_indexed(page, |key, row, live, replaced| {
            if !live {
                self.live.remove(&key);
            } else if replaced {
                self.live.insert(key, (first, row));
            }
        })
    }

    pub(crate) fn finish(self) -> io::Result<Expected> {
        let mut winners = Vec::with_capacity(self.mirror.messages.len());
        for (key, message) in self.mirror.messages {
            winners.push((
                key,
                Winner::from_message(&message, self.live.get(&key).copied())?,
            ));
        }
        let sources = self
            .mirror
            .by_channel
            .into_iter()
            .map(|(key, channel)| (key, channel.messages.len(), channel.title))
            .collect();
        Ok(Expected { winners, sources })
    }
}

pub(crate) struct Expected {
    pub winners: Vec<(Cursor, Winner)>,
    pub sources: Vec<(ChannelId, usize, Option<discord::Title>)>,
}

#[test]
fn only_live_ties_request_a_body_and_never_guess_on_failed_lookup() -> io::Result<()> {
    use super::fixture::{deleted, edit, message, pack, page, roster};
    let roster = roster();
    let claim = |row| VerifiedPage::unpack(&roster, &pack(page(&roster, 10, &[row])));
    let first = claim(message(9))?;
    let later = claim(edit(9, "replacement", "2026-01-01T01:00:00Z"))?;
    let tombstone = claim(deleted(9))?;
    let other = claim(message(10))?;
    let no_read = |_| panic!("unexpected read of a prior body");
    let original = || first.update((1, 0), None, no_read);
    assert!(
        first
            .update((2, 0), Some(original()?), |loc| {
                assert_eq!(loc, (1, 0));
                Err(io::ErrorKind::NotFound.into())
            })
            .is_err()
    );
    assert!(
        first
            .update((2, 0), Some(original()?), |_| Ok(&other))
            .is_err()
    );
    assert!(
        first
            .update((2, 0), Some(original()?), |_| Ok(&tombstone))
            .is_err()
    );
    let revised = later.update((2, 0), Some(original()?), no_read)?;
    let unchanged = first.update((3, 0), Some(revised), no_read)?;
    assert_eq!(unchanged.body, Some((2, 0)));
    let removed = tombstone.update((4, 0), Some(unchanged), no_read)?;
    assert_eq!(removed.body, None);
    let retry = later.update((5, 0), Some(removed), no_read)?;
    assert_eq!(retry.body, None);
    let key = (9, 7, 8);
    assert!(!retry.resolve(key, no_read)?.live());
    assert!(original()?.resolve(key, |_| Ok(&later)).is_err());
    assert!(original()?.resolve((9, 7, 11), |_| Ok(&first)).is_err());
    Ok(())
}
