//! Arrange native rows by returning their indices in the desired order.
//! Only the codec needs to know how to carry the references back.
use super::{array, question, rest};
use minicbor::{Decoder, Encoder, decode::Error};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access<T> {
    Withheld,
    Unknown,
    Known(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Person { online: Access<bool> },
    Channel { archived: bool, unread: Access<u32> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub source: Source,
}

pub struct Page<'a> {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub dark: bool,
    pub entries: Vec<Entry<'a>>,
}

fn extra<'a, T: minicbor::Decode<'a, ()>>(d: &mut Decoder<'a>, n: u64) -> Result<Access<T>, Error> {
    if n == 0 {
        return Ok(Access::Withheld);
    }
    let value = d.decode::<Option<T>>()?;
    rest(d, n - 1)?;
    Ok(value.map_or(Access::Unknown, Access::Known))
}

pub fn draw(data: &[u8], arrange: impl FnOnce(&Page<'_>) -> Vec<usize>) -> Vec<u8> {
    question(data, |d| {
        let fields = array(d, 6)?;
        if d.str()? != "home" {
            return Err(Error::message("unknown pane"));
        }
        let mut page = Page {
            width: d.u32()?,
            height: d.u32()?,
            scale: d.u32()?,
            dark: d.bool()?,
            entries: vec![],
        };
        let count = array(d, 0)?;
        if count > 64 {
            return Err(Error::message("too many directory entries"));
        }
        let mut refs = Vec::new();
        for _ in 0..count {
            let n = array(d, 3)?;
            let source = d.u8()?;
            let reference = d.bytes()?;
            if reference.len() != 16 {
                return Err(Error::message("invalid directory reference"));
            }
            refs.push((source, reference));
            let name = d.str()?;
            let source = match source {
                0 => Source::Person {
                    online: extra(d, n - 3)?,
                },
                1 if n >= 4 => Source::Channel {
                    archived: d.bool()?,
                    unread: extra(d, n - 4)?,
                },
                _ => return Err(Error::message("unknown directory source")),
            };
            page.entries.push(Entry { name, source });
        }
        rest(d, fields - 6)?;
        let order = arrange(&page);
        let mut seen = BTreeSet::new();
        let mut e = Encoder::new(Vec::new());
        e.array(u64::try_from(order.len()).unwrap()).unwrap();
        for index in order {
            assert!(seen.insert(index), "repeated directory entry");
            let (source, reference) = refs[index];
            e.array(2)
                .unwrap()
                .u8(source)
                .unwrap()
                .bytes(reference)
                .unwrap();
        }
        Ok(e.into_writer())
    })
}
