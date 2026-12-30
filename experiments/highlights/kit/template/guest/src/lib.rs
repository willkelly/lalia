//! The byte interface is private to the kit. An author sees one immutable
//! question, with run-local IDs for drawing and indices for reduction.
use minicbor::{Decoder, Encoder, data::Type, decode::Error};
use std::collections::BTreeSet;

pub mod dated;
pub mod directory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value<'a> {
    Empty,
    Check(bool),
    Text(&'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change<'a> {
    pub author: u32,
    pub mine: bool,
    pub kind: u32,
    pub value: Value<'a>,
}

#[derive(Clone, Debug)]
pub struct Entry<'a> {
    /// None is Missing. Link handles never authorize an action.
    pub links: Vec<Option<u32>>,
    pub id: u32,
    pub target: u32,
    pub change: Change<'a>,
}

pub struct View<'a> {
    pub instance: &'a str,
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub dark: bool,
    pub supported: Vec<u32>,
    pub entries: Vec<Entry<'a>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Leaf {
    Text(String),
    Button(Control),
    Checkbox(Control, bool),
    Field(Control),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Control {
    pub key: u32,
    pub label: String,
    pub enabled: bool,
    pub kind: u32,
    pub target: u32,
}

impl Control {
    pub fn new(key: u32, label: impl Into<String>, kind: u32, target: u32) -> Self {
        Self {
            key,
            label: label.into(),
            enabled: true,
            kind,
            target,
        }
    }
}

pub type Rows = Vec<Vec<Leaf>>;
pub type Kept = Vec<(usize, bool)>;

fn array(d: &mut Decoder<'_>, min: u64) -> Result<u64, Error> {
    d.array()?
        .filter(|&n| n >= min)
        .ok_or(Error::message("short or indefinite array"))
}

fn rest(d: &mut Decoder<'_>, extra: u64) -> Result<(), Error> {
    for _ in 0..extra {
        d.skip()?;
    }
    Ok(())
}

fn value<'a>(d: &mut Decoder<'a>) -> Result<Value<'a>, Error> {
    let value = match d.datatype()? {
        Type::Null => {
            d.null()?;
            Value::Empty
        }
        Type::Bool => Value::Check(d.bool()?),
        _ => {
            let s = d.str()?;
            if s.len() > 1024 {
                return Err(Error::message("long text"));
            }
            Value::Text(s)
        }
    };
    Ok(value)
}

fn question<T>(data: &[u8], read: impl FnOnce(&mut Decoder<'_>) -> Result<T, Error>) -> T {
    assert!((1..=524_288).contains(&data.len()));
    let mut d = Decoder::new(data);
    let value = read(&mut d).expect("bad pane request");
    assert_eq!(d.position(), data.len());
    value
}

pub fn reduce(data: &[u8], choose: impl FnOnce(&str, &[Change<'_>]) -> Kept) -> Vec<u8> {
    let (kept, count) = question(data, |d| {
        let fields = array(d, 2)?;
        let instance = d.str()?;
        let n = array(d, 1)?;
        assert!(n <= 255);
        let mut changes = Vec::new();
        for _ in 0..n {
            let fields = array(d, 4)?;
            changes.push(Change {
                kind: d.u32()?,
                value: value(d)?,
                author: d.u32()?,
                mine: d.bool()?,
            });
            rest(d, fields - 4)?;
        }
        rest(d, fields - 2)?;
        Ok((choose(instance, &changes), changes.len()))
    });
    let mut e = Encoder::new(Vec::new());
    e.array(kept.len().try_into().unwrap()).unwrap();
    for (at, &(index, draw)) in kept.iter().enumerate() {
        assert!(index < count);
        if at == 0 {
            assert_eq!(index, 0);
        } else {
            assert!(index > kept[at - 1].0 && (!draw || kept[0].1));
        }
        e.array(2)
            .unwrap()
            .u8(index.try_into().unwrap())
            .unwrap()
            .bool(draw)
            .unwrap();
    }
    e.into_writer()
}

pub fn draw(data: &[u8], paint: impl FnOnce(&View<'_>) -> Rows) -> Vec<u8> {
    let mut ids = BTreeSet::new();
    let rows = question(data, |d| {
        let fields = array(d, 7)?;
        let mut view = View {
            instance: d.str()?,
            width: d.u32()?,
            height: d.u32()?,
            scale: d.u32()?,
            dark: d.bool()?,
            supported: Vec::new(),
            entries: Vec::new(),
        };
        for _ in 0..array(d, 0)? {
            view.supported.push(d.u32()?);
        }
        let n = array(d, 0)?;
        assert!(n <= 255);
        for _ in 0..n {
            let fields = array(d, 7)?;
            let id = d.u32()?;
            let kind = d.u32()?;
            let target = d.u32()?;
            assert!(target == 0 || ids.contains(&target));
            assert!(id != 0 && ids.insert(id));
            let value = value(d)?;
            let change = Change {
                kind,
                value,
                author: d.u32()?,
                mine: d.bool()?,
            };
            let count = array(d, 0)?;
            assert!(count <= 8);
            let links = (0..count).map(|_| d.decode()).collect::<Result<_, _>>()?;
            view.entries.push(Entry {
                id,
                target,
                change,
                links,
            });
            rest(d, fields - 7)?;
        }
        rest(d, fields - 7)?;
        Ok(paint(&view))
    });
    encode(rows, &ids)
}

fn encode(rows: Rows, ids: &BTreeSet<u32>) -> Vec<u8> {
    let mut e = Encoder::new(Vec::new());
    // The host has an explicit Full answer for 65 rows. Send a complete
    // over-limit tree instead of dropping the tail of an author's list.
    let full = || [vec![0x98, 65], [0x81, 0x82, 0, 0x60].repeat(65)].concat();
    if rows.len() > 64 || rows.iter().map(Vec::len).sum::<usize>() > 256 {
        return full();
    }
    let mut keys = BTreeSet::new();
    e.array(rows.len().try_into().unwrap()).unwrap();
    for row in rows {
        assert!((1..=8).contains(&row.len()));
        e.array(row.len().try_into().unwrap()).unwrap();
        for leaf in row {
            let (role, control, checked) = match leaf {
                Leaf::Text(s) => {
                    assert!(s.len() <= 1024);
                    e.array(2).unwrap().u8(0).unwrap().str(&s).unwrap();
                    continue;
                }
                Leaf::Button(c) => (1, c, None),
                Leaf::Checkbox(c, b) => (2, c, Some(b)),
                Leaf::Field(c) => (3, c, None),
            };
            assert!(control.key != 0 && keys.insert(control.key));
            assert!(control.target == 0 || ids.contains(&control.target));
            assert!(!control.label.is_empty());
            if control.label.len() > 1024 {
                return full();
            }
            e.array(if checked.is_some() { 7 } else { 6 }).unwrap();
            e.u8(role)
                .unwrap()
                .u32(control.key)
                .unwrap()
                .str(&control.label)
                .unwrap();
            e.bool(control.enabled)
                .unwrap()
                .u32(control.kind)
                .unwrap()
                .u32(control.target)
                .unwrap();
            if let Some(b) = checked {
                e.bool(b).unwrap();
            }
        }
    }
    let bytes = e.into_writer();
    if bytes.len() > 65536 { full() } else { bytes }
}
