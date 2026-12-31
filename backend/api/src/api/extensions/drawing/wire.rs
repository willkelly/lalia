//! One untrusted reply parser for installed packages and the author kit.
//! A syntactically valid handle still needs a lookup in the offering view.
use lalia_node::sync::app_reader::Body;
use minicbor::{Decoder, Encoder, bytes::ByteArray, data::Type};
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, io};

pub const CHECK_VIEW: (u32, u32, u32, bool) = (320, 240, 1000, false);
pub const PANE: &[u8] = &[0, 1, 2, 3, 8, 9, 10, 11];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Selection {
    #[default]
    All,
    Kind(u32),
    Linked(u32),
}

fn selection(d: &mut Decoder<'_>) -> Result<Selection, Error> {
    let ty = d.datatype()?;
    Ok(if ty == Type::Null {
        d.null()?;
        Selection::All
    } else if ty == Type::Array {
        require(array(d)? == 1)?;
        let id = d.u32()?;
        require(id != 0)?;
        Selection::Linked(id)
    } else {
        Selection::Kind(d.u32()?)
    })
}

impl Selection {
    pub fn allowed(self, declared: impl Fn(u32) -> bool, offered: impl Fn(u32) -> bool) -> bool {
        match self {
            Self::All => true,
            Self::Kind(kind) => declared(kind),
            Self::Linked(id) => offered(id),
        }
    }
}

/// Only the installation/startup question has no selection source.
/// No record handles exist yet, even for disabled controls.
pub fn initial(
    kinds: &BTreeSet<u32>,
    draw: impl FnOnce(Vec<u8>) -> io::Result<Vec<u8>>,
) -> io::Result<Selection> {
    let mut e = begin("home", CHECK_VIEW, PANE);
    e.array(0).unwrap();
    sources(&mut e, 0, &[], 0);
    e.null().unwrap();
    let bytes = draw(finish(e)?)?;
    let reply = tree(&bytes, PANE).map_err(io::Error::other)?;
    let invalid = io::ErrorKind::InvalidData;
    let allowed = |choice: Selection| choice.allowed(|k| kinds.contains(&k), |_| false);
    for leaf in reply.columns.into_iter().flatten().flatten() {
        let valid = match leaf {
            Leaf::Text(_) | Leaf::Cell(..) => true,
            Leaf::Page(.., choice) => allowed(choice),
            Leaf::Control {
                kind,
                target,
                links,
                ..
            } => kinds.contains(&kind) && target == 0 && links.is_empty(),
            Leaf::Mark
            | Leaf::Destination(..)
            | Leaf::Form(_)
            | Leaf::Date(_)
            | Leaf::Author(_)
            | Leaf::Time(_) => false,
        };
        if !valid {
            return Err(invalid.into());
        }
    }
    match reply.effect {
        None => Ok(Selection::All),
        Some(Effect::Initial(choice)) if allowed(choice) => Ok(choice),
        _ => Err(invalid.into()),
    }
}

pub fn pane_end(e: &mut Encoder<Vec<u8>>, state: &[u8], choice: Selection) {
    sources(e, 0, state, 1);
    e.array(2).unwrap().u8(4).unwrap();
    match choice {
        Selection::All => e.null(),
        Selection::Kind(kind) => e.u32(kind),
        Selection::Linked(id) => e.encode([id]),
    }
    .unwrap()
    .null()
    .unwrap();
}

pub fn group(format: u32, count: usize) -> Encoder<Vec<u8>> {
    let mut e = Encoder::new(Vec::new());
    e.array(2).unwrap().u32(format).unwrap();
    e.array(count.try_into().unwrap()).unwrap();
    e
}

pub fn change(e: &mut Encoder<Vec<u8>>, kind: u32, data: &[u8], (author, mine): (u32, bool)) {
    e.array(4).unwrap().u32(kind).unwrap().bytes(data).unwrap();
    e.u32(author).unwrap().bool(mine).unwrap();
}

pub fn begin(name: &str, view: (u32, u32, u32, bool), supported: &[u8]) -> Encoder<Vec<u8>> {
    let mut e = Encoder::new(Vec::new());
    e.array(11)
        .unwrap()
        .str(name)
        .unwrap()
        .u32(view.0)
        .unwrap()
        .u32(view.1)
        .unwrap()
        .u32(view.2)
        .unwrap()
        .bool(view.3)
        .unwrap()
        .encode(supported)
        .unwrap();
    e
}

pub fn record(
    e: &mut Encoder<Vec<u8>>,
    format: u32,
    id: u32,
    (kind, target): (u32, u32),
    data: &[u8],
    (author, mine): (u32, bool),
    links: &[Option<u32>],
) {
    e.array(8).unwrap().u32(id).unwrap();
    e.u32(kind).unwrap().u32(target).unwrap();
    e.bytes(data).unwrap();
    e.u32(author).unwrap().bool(mine).unwrap();
    e.encode(links).unwrap().u32(format).unwrap();
}

pub fn sources(e: &mut Encoder<Vec<u8>>, place: u8, state: &[u8], count: usize) {
    e.u8(place)
        .unwrap()
        .bytes(state)
        .unwrap()
        .array(count.try_into().unwrap())
        .unwrap();
}

pub fn finish(e: Encoder<Vec<u8>>) -> io::Result<Vec<u8>> {
    let bytes = e.into_writer();
    if bytes.len() > 512 << 10 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    TooMuch,
    Newer,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid extension reply",
            Self::TooMuch => "extension reply exceeds limits",
            Self::Newer => "unsupported leaf",
        })
    }
}

impl std::error::Error for Error {}

impl From<minicbor::decode::Error> for Error {
    fn from(_: minicbor::decode::Error) -> Self {
        Self::Invalid
    }
}

fn array(d: &mut Decoder<'_>) -> Result<u64, Error> {
    d.array()?.ok_or(Error::Invalid)
}

fn require(valid: bool) -> Result<(), Error> {
    valid.then_some(()).ok_or(Error::Invalid)
}

pub use lalia_node::sync::app_reader::fold::{Key, Reduction};

pub fn reduction(bytes: &[u8], sent: usize) -> Result<Reduction, Error> {
    require((1..=255).contains(&sent) && bytes.len() <= 65536)?;
    let mut d = Decoder::new(bytes);
    require(array(&mut d)? == 2)?;
    let mut answer = Reduction::default();
    let keep = array(&mut d)?;
    require(keep <= 255)?;
    for _ in 0..keep {
        let fields = array(&mut d)?;
        require(matches!(fields, 2 | 3))?;
        let index = usize::from(d.u8()?);
        let show = d.bool()?;
        let key = if fields == 2 {
            None
        } else if d.datatype()? == Type::Array {
            require(array(&mut d)? == 2)?;
            Some(Key::Interval(d.i64()?, d.i64()?))
        } else {
            Some(Key::Sort(d.i64()?))
        };
        answer.keep.push((index, show, key));
    }
    let free = array(&mut d)?;
    require(free <= 255)?;
    for _ in 0..free {
        answer.free.push(usize::from(d.u8()?));
    }
    require(d.position() == bytes.len() && answer.valid(sent))?;
    Ok(answer)
}

pub type Field = (String, bool, bool);

#[derive(Debug, PartialEq, Eq)]
pub enum Leaf<'a> {
    Text(&'a str),
    Control {
        role: u8,
        key: u32,
        label: &'a str,
        enabled: bool,
        kind: u32,
        target: u32,
        checked: bool,
        data: &'a [u8],
        links: Vec<u32>,
    },
    Mark,
    Destination(u8, [u8; 16]),
    Form(Vec<Field>),
    Date(u32),
    Author(u32),
    Time(u32),
    Cell(&'a str, u8, &'a str),
    Page(u32, &'a str, bool, &'a [u8], Selection),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Random(usize, usize),
    Initial(Selection),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Tree<'a> {
    pub columns: Vec<Vec<Vec<Leaf<'a>>>>,
    pub state: &'a [u8],
    pub effect: Option<Effect>,
}

impl<'a> Tree<'a> {
    pub fn passive(mut self) -> Result<Vec<Vec<Leaf<'a>>>, Error> {
        require(self.columns.len() <= 1 && self.state.is_empty() && self.effect.is_none())?;
        Ok(self.columns.pop().unwrap_or_default())
    }

    pub fn single_rows<T>(
        self,
        mut read: impl FnMut(&Leaf<'a>) -> Option<T>,
    ) -> Result<Vec<T>, Error> {
        let mut values = Vec::new();
        for row in self.passive()? {
            let [leaf] = row.as_slice() else {
                return Err(Error::Invalid);
            };
            values.push(read(leaf).ok_or(Error::Invalid)?);
        }
        Ok(values)
    }
}

const DIRECTORY: &[u8] = &[5];
pub type Destinations = BTreeMap<(u8, [u8; 16]), usize>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DirectoryExtra {
    Withheld,
    Presence(Option<bool>),
    Unread(Option<u32>),
}

/// Only channels have an archived flag. Omit withheld values entirely;
/// null describes an unknown value that the user did grant.
pub fn directory<'a>(
    view: (u32, u32, u32, bool),
    rows: impl ExactSizeIterator<Item = ([u8; 16], &'a str, Option<bool>, DirectoryExtra)>,
) -> Result<(Vec<u8>, Destinations), Error> {
    use DirectoryExtra::*;
    let mut e = begin("home", view, DIRECTORY);
    e.array(0).unwrap();
    sources(&mut e, 0, &[], rows.len());
    let mut offered = Destinations::new();
    for (i, (reference, name, archived, extra)) in rows.enumerate() {
        let source = u8::from(archived.is_some());
        require(offered.insert((source, reference), i).is_none())?;
        let id = ByteArray::from(reference);
        match (archived, extra) {
            (None, Withheld) => e.encode((source, id, name)),
            (None, Presence(online)) => e.encode((source, id, name, online)),
            (Some(a), Withheld) => e.encode((source, id, name, a)),
            (Some(a), Unread(count)) => e.encode((source, id, name, a, count)),
            _ => return Err(Error::Invalid),
        }
        .unwrap();
    }
    e.null().unwrap();
    Ok((finish(e).map_err(|_| Error::TooMuch)?, offered))
}

pub fn destinations(mut offered: Destinations, bytes: &[u8]) -> Result<Vec<usize>, Error> {
    tree(bytes, DIRECTORY)?.single_rows(|leaf| {
        let Leaf::Destination(source, id) = leaf else {
            return None;
        };
        offered.remove(&(*source, *id))
    })
}

fn state<'a>(d: &mut Decoder<'a>) -> Result<&'a [u8], Error> {
    let bytes = d.bytes()?;
    require(bytes.len() <= 4096)?;
    Ok(bytes)
}

fn label<'a>(d: &mut Decoder<'a>) -> Result<&'a str, Error> {
    let label = d.str()?;
    if label.len() > 1024 {
        return Err(Error::Invalid);
    }
    Ok(label)
}

fn leaf<'a>(
    d: &mut Decoder<'a>,
    supported: &[u8],
    keys: &mut BTreeSet<u32>,
) -> Result<Leaf<'a>, Error> {
    let fields = array(d)?;
    let tag = d.u32()?;
    let role = u8::try_from(tag).map_err(|_| Error::Newer)?;
    if !supported.contains(&role) {
        return Err(Error::Newer);
    }
    Ok(match (role, fields) {
        (0, 2) => Leaf::Text(label(d)?),
        (1, 8) | (2 | 3, 7) | (11, 6) => {
            let key = d.u32()?;
            let label = label(d)?;
            require(key != 0 && keys.insert(key) && !label.is_empty())?;
            let enabled = d.bool()?;
            if role == 11 {
                return Ok(Leaf::Page(key, label, enabled, state(d)?, selection(d)?));
            }
            let (kind, target) = (d.u32()?, d.u32()?);
            let data = if role == 1 { d.bytes()? } else { &[] };
            let links = if role == 2 {
                Vec::new()
            } else {
                let n = usize::try_from(array(d)?).map_err(|_| Error::Invalid)?;
                require(n <= Body::LINKS && data.len() <= Body::data_limit(n))?;
                let links = (0..n).map(|_| d.u32()).collect::<Result<Vec<_>, _>>()?;
                require(!links.contains(&0) && !links.contains(&target))?;
                links
            };
            Leaf::Control {
                role,
                key,
                label,
                enabled,
                kind,
                target,
                checked: role == 2 && d.bool()?,
                data,
                links,
            }
        }
        (4, 1) => Leaf::Mark,
        (5, 3) => Leaf::Destination(d.u8()?, d.bytes()?.try_into().map_err(|_| Error::Invalid)?),
        (6, 2) => {
            let n = array(d)?;
            require((1..=8).contains(&n))?;
            let mut fields = Vec::new();
            let mut labels = BTreeSet::new();
            for _ in 0..n {
                require(array(d)? == 3)?;
                let name = d.str()?;
                require(
                    !name.trim().is_empty()
                        && name.len() <= 128
                        && !name
                            .chars()
                            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                        && labels.insert(name),
                )?;
                fields.push((name.to_owned(), d.bool()?, d.bool()?));
            }
            Leaf::Form(fields)
        }
        (7, 2) => Leaf::Date(d.u32()?),
        (8, 2) => Leaf::Author(d.u32()?),
        (9, 2) => Leaf::Time(d.u32()?),
        (10, 4) => {
            let (symbol, tone, spoken) = (label(d)?, d.u8()?, label(d)?);
            require(tone <= 3 && !symbol.is_empty() && !spoken.trim().is_empty())?;
            Leaf::Cell(symbol, tone, spoken)
        }
        _ => return Err(Error::Invalid),
    })
}

pub fn tree<'a>(bytes: &'a [u8], supported: &[u8]) -> Result<Tree<'a>, Error> {
    if bytes.len() > 64 << 10 {
        return Err(Error::TooMuch);
    }
    let mut d = Decoder::new(bytes);
    require(array(&mut d)? == 3)?;
    let count = array(&mut d)?;
    if count > 8 {
        return Err(Error::TooMuch);
    }
    let mut columns = Vec::new();
    let mut keys = BTreeSet::new();
    let (mut rows, mut total) = (0, 0);
    for _ in 0..count {
        let height = array(&mut d)?;
        require(height != 0)?;
        if height > 64 - rows {
            return Err(Error::TooMuch);
        }
        rows += height;
        let mut column = Vec::new();
        for _ in 0..height {
            let n = array(&mut d)?;
            require((1..=8).contains(&n))?;
            if total + n > 256 {
                return Err(Error::TooMuch);
            }
            total += n;
            let mut row = Vec::new();
            for _ in 0..n {
                row.push(leaf(&mut d, supported, &mut keys)?);
            }
            column.push(row);
        }
        columns.push(column);
    }
    let state = state(&mut d)?;
    let effect = if d.datatype()? == Type::Null {
        d.null()?;
        None
    } else {
        require(columns.is_empty() && state.is_empty())?;
        Some(match (array(&mut d)?, d.u8()?) {
            (3, 1) => {
                let (size, maximum) = (usize::from(d.u16()?), usize::from(d.u16()?));
                require((1..=1024).contains(&size) && (1..=1031).contains(&maximum))?;
                Effect::Random(size, maximum)
            }
            (2, 2) => Effect::Initial(selection(&mut d)?),
            _ => return Err(Error::Invalid),
        })
    };
    require(d.position() == bytes.len())?;
    Ok(Tree {
        columns,
        state,
        effect,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicbor::bytes::ByteVec;

    // The mutation runner checks the assertion site of each named case.
    #[track_caller]
    fn check(columns: impl minicbor::Encode<()>, expected: Option<Error>, case: &str, n: usize) {
        let bytes = minicbor::to_vec((columns, ByteVec::from(vec![]), None::<()>)).unwrap();
        assert_eq!(tree(&bytes, PANE).err(), expected, "{case} {n}");
    }

    #[test]
    fn row_and_leaf_totals_span_columns() {
        let text = (0, "x");
        for n in [7, 8, 9] {
            let columns = vec![[[text]]; n];
            check(columns, (n > 8).then_some(Error::TooMuch), "columns", n);
            check(
                [[vec![text; n]]],
                (n > 8).then_some(Error::Invalid),
                "width",
                n,
            );
        }
        for n in [63, 64, 65] {
            let columns = [vec![[text]; 32], vec![[text]; n - 32]];
            check(columns, (n > 64).then_some(Error::TooMuch), "rows", n);
        }
        for n in [255, 256, 257] {
            let leaves = vec![text; n];
            let rows: Vec<_> = leaves.chunks(8).collect();
            let columns = rows.split_at(16);
            check(columns, (n > 256).then_some(Error::TooMuch), "total", n);
        }
    }

    #[test]
    fn reduction_limits_apply_to_each_array() {
        for n in [254, 255, 256] {
            let keep: Vec<_> = (0..n).map(|i| (i, true)).collect();
            let free: Vec<_> = (0..n).collect();
            for bytes in [
                minicbor::to_vec((&keep, Vec::<u8>::new())).unwrap(),
                minicbor::to_vec(([(0, false)], &free)).unwrap(),
            ] {
                assert_eq!(reduction(&bytes, 255).is_ok(), n <= 255);
            }
        }
    }

    #[test]
    fn pane_label_and_link_limits() {
        for n in [1023, 1024, 1025] {
            let label = format!("{}é", "x".repeat(n - 2));
            let error = (n > 1024).then_some(Error::Invalid);
            check([[[(0, &label)]]], error, "text bound", n);
            check([[[(2, 1, &label, true, 1, 0, false)]]], error, "control", n);
            check([[[(10, "x", 0, &label)]]], error, "spoken", n);
            check([[[(10, &label, 0, "x")]]], error, "symbol", n);
        }
        for n in [7, 8, 9] {
            let links: Vec<_> = (1_u32..).take(n).collect();
            let error = (n > 8).then_some(Error::Invalid);
            let button = (1, 1, "Save", true, 1, 0, ByteVec::from(vec![]), &links);
            let field = (3, 1, "Edit", true, 1, 0, &links);
            check([[[button]]], error, "button links", n);
            check([[[field]]], error, "field links", n);
        }
        for n in [0, 8] {
            let links: Vec<_> = (1_u32..).take(n).collect();
            let limit = Body::data_limit(n);
            for size in [limit - 1, limit, limit + 1] {
                let data = ByteVec::from(vec![0; size]);
                let button = (1, 1, "Save", true, 1, 0, data, &links);
                check(
                    [[[button]]],
                    (size > limit).then_some(Error::Invalid),
                    "data",
                    size,
                );
            }
        }
    }

    #[test]
    fn returned_and_page_state_each_get_the_full_budget() {
        for (returned, page) in [(4095, 4095), (4096, 4096), (4097, 0), (0, 4097)] {
            let state = ByteVec::from(vec![1; returned]);
            let next = ByteVec::from(vec![2; page]);
            let leaf = (11, 1, "Next", true, &next, None::<()>);
            let bytes = minicbor::to_vec(([[[leaf]]], &state, None::<()>)).unwrap();
            let reply = tree(&bytes, PANE);
            if returned > 4096 || page > 4096 {
                assert_eq!(
                    reply,
                    Err(Error::Invalid),
                    "returned {returned}, page {page}"
                );
            } else {
                let reply = reply.unwrap();
                assert_eq!(reply.state, &state[..]);
                let expected = Leaf::Page(1, "Next", true, &next, Selection::All);
                assert_eq!(reply.columns[0][0], [expected]);
            }
        }
    }
}
