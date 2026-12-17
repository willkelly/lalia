//! One signed copy is also one link in the writer's private manifest.
//! Store reports are hints. Only follow addresses from verified links.
use super::*;

pub(super) const FEATURE: &str = "history-range";
pub const MAX_ENTRY: usize = 30 * 1024;
const SELECTION: usize = 1 + 32 + 8 + AEAD_OVERHEAD;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Source {
    pub owner: Id,
    pub issuer: Id,
    pub generation: Id,
    pub handle: Id,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Point {
    pub source: Source,
    pub number: u64,
    pub address: Id,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Link {
    pub point: Point,
    pub previous: Option<Point>,
}

pub(super) struct Position {
    number: u64,
    previous: Option<Id>,
}

impl Position {
    fn parent(&self) -> Value {
        self.previous.map_or(Value::Null, bytes)
    }

    fn aad(&self, info: Id) -> io::Result<Aad<Vec<u8>>> {
        let fields = Array(vec![bytes(info), Unsigned(self.number), self.parent()]);
        let digest = signed::hash("directHistorySelection", &fields).map_err(|_| invalid())?;
        Ok(Aad::from(digest.to_vec()))
    }

    pub(super) fn seal(
        &self,
        key: &Key,
        info: Id,
        incoming: bool,
        event: Id,
        received: i64,
    ) -> io::Result<(Value, Value)> {
        let mut clear = Zeroizing::new([0; 41]);
        clear[0] = u8::from(incoming);
        clear[1..33].copy_from_slice(&event);
        clear[33..].copy_from_slice(&received.to_be_bytes());
        let sealed = key.encrypt(self.aad(info)?, clear.as_slice())?;
        let fields = Array(vec![Unsigned(self.number), self.parent(), Bytes(sealed)]);
        Ok((
            Array(vec![Value::Text(FEATURE.into())]),
            Map(vec![(FEATURE.into(), fields)]),
        ))
    }
}

pub(super) struct Manifest {
    position: Position,
    sealed: [u8; SELECTION],
}

impl Manifest {
    pub(super) fn parse(
        required: &[Value],
        extensions: &[(String, Value)],
    ) -> io::Result<Option<Self>> {
        let field = extensions.iter().find(|(name, _)| name == FEATURE);
        if required.is_empty() && field.is_none() {
            return Ok(None);
        }
        if !matches!(required, [Value::Text(name)] if name == FEATURE) {
            return Err(invalid());
        }
        let Some((_, Array(values))) = field else {
            return Err(invalid());
        };
        let [Unsigned(number), parent, Bytes(sealed)] = values.as_slice() else {
            return Err(invalid());
        };
        let previous = match (number, parent) {
            (1, Value::Null) => None,
            (2.., Bytes(id)) => Some(id.as_slice().try_into().map_err(|_| invalid())?),
            _ => return Err(invalid()),
        };
        Ok(Some(Self {
            position: Position {
                number: *number,
                previous,
            },
            sealed: sealed.as_slice().try_into().map_err(|_| invalid())?,
        }))
    }

    pub(super) fn open(&self, key: &Key, info: Id, address: Id) -> io::Result<Selection> {
        let clear = key.decrypt(self.position.aad(info)?, &self.sealed)?;
        let (direction, rest) = clear.split_first().ok_or_else(invalid)?;
        let (event, time) = rest.split_first_chunk().ok_or_else(invalid)?;
        Ok(Selection {
            address,
            incoming: match direction {
                0 => false,
                1 => true,
                _ => return Err(invalid()),
            },
            event: *event,
            received: i64::from_be_bytes(time.try_into().map_err(|_| invalid())?),
        })
    }
}

impl Stream<'_> {
    fn source(&self) -> Source {
        Source {
            owner: self.owner,
            issuer: self.issuer,
            generation: self.generation,
            handle: self.handle,
        }
    }

    /// The caller must save these exact bytes before advancing its head.
    pub fn seal_next(
        &self,
        signer: &SigningKey,
        text: &Text,
        previous: Option<Point>,
    ) -> io::Result<(Point, Vec<u8>)> {
        let source = self.source();
        let number = match previous {
            None => 1,
            Some(p) if p.source == source && p.number != 0 => {
                p.number.checked_add(1).ok_or_else(invalid)?
            }
            _ => return Err(invalid()),
        };
        let position = Position {
            number,
            previous: previous.map(|p| p.address),
        };
        let frontier = self.view.history_frontier();
        if frontier.len() > MAX_ENTRY / 32 {
            return Err(invalid());
        }
        let (object, selection) = self.seal_at(signer, text, Some(position))?;
        let wire = signed::encode(&Array(vec![
            bytes(self.owner),
            bytes(self.issuer),
            bytes(self.handle),
            Bytes(frontier.into_flattened()),
            Bytes(object.header),
            Bytes(object.body),
        ]))
        .map_err(|_| invalid())?;
        if wire.len() > MAX_ENTRY {
            return Err(invalid());
        }
        Ok((
            Point {
                source,
                number,
                address: selection.address,
            },
            wire,
        ))
    }
}

/// Custody startup interleaves issuers in filesystem order. Bound the
/// historical projections retained even if every packet has a new frontier.
#[derive(Default)]
pub struct Views {
    tip: Option<Id>,
    current: Vec<Id>,
    prior: std::collections::VecDeque<(Vec<Id>, Roster)>,
}

impl Views {
    fn resolve<'a>(&'a mut self, roster: &'a Roster, frontier: &[Id]) -> io::Result<&'a Roster> {
        if self.tip != Some(roster.tip()) {
            self.tip = Some(roster.tip());
            self.current = roster.history_frontier();
            self.prior.clear();
        }
        if self.current == frontier {
            return Ok(roster);
        }
        if let Some(index) = self.prior.iter().position(|(ids, _)| ids == frontier) {
            return Ok(&self.prior[index].1);
        }
        let view = roster.history_view(frontier).map_err(|_| invalid())?;
        if self.prior.len() == 8 {
            self.prior.pop_front();
        }
        self.prior.push_back((frontier.to_vec(), view));
        Ok(&self.prior.back().unwrap().1)
    }

    fn inspect<T>(
        &mut self,
        roster: &Roster,
        wire: &[u8],
        accept: impl FnOnce(Link, &Verified<'_>, &Manifest) -> io::Result<T>,
    ) -> io::Result<T> {
        if wire.len() > MAX_ENTRY {
            return Err(invalid());
        }
        let Array(fields) = signed::decode(wire).map_err(|_| invalid())? else {
            return Err(invalid());
        };
        let [
            Bytes(owner),
            Bytes(issuer),
            Bytes(handle),
            Bytes(packed),
            Bytes(header),
            Bytes(body),
        ] = <[Value; 6]>::try_from(fields).map_err(|_| invalid())?
        else {
            return Err(invalid());
        };
        let (frontier, []) = packed.as_chunks::<32>() else {
            return Err(invalid());
        };
        let view = self.resolve(roster, frontier)?;
        let id = |bytes: Vec<u8>| bytes.try_into().map_err(|_| invalid());
        let stream = Stream::new(view, id(owner)?, id(issuer)?, id(handle)?).ok_or_else(invalid)?;
        let object = Object { header, body };
        let verified = stream.verify(&object)?;
        let manifest = verified.range.as_ref().ok_or_else(invalid)?;
        let source = stream.source();
        let number = manifest.position.number;
        let point = Point {
            source,
            number,
            address: verified.address,
        };
        let previous = manifest.position.previous.map(|address| Point {
            source,
            number: number - 1,
            address,
        });
        accept(Link { point, previous }, &verified, manifest)
    }

    /// Historical evidence only. Check the authenticated endpoint separately
    /// on every deposit and read; neither a handle nor this link is authority.
    pub fn verify(&mut self, roster: &Roster, wire: &[u8]) -> io::Result<Link> {
        self.inspect(roster, wire, |link, _, _| Ok(link))
    }

    /// A pinned point, not the storage peer, chooses the exact next object.
    pub fn open(
        &mut self,
        roster: &Roster,
        wire: &[u8],
        expected: Point,
        key: &hpke::Secret,
    ) -> io::Result<(Post, Selection, Option<Point>)> {
        self.inspect(roster, wire, |link, verified, manifest| {
            if link.point != expected || key.public() != expected.source.generation {
                return Err(invalid());
            }
            let secret = Key::unwrap_for(key, &verified.info, &verified.wrap)?;
            let selection = manifest.open(&secret, verified.info, expected.address)?;
            let post = verified.original(&secret, selection)?;
            Ok((post, selection, link.previous))
        })
    }
}
