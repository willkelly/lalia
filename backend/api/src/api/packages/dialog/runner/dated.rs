//! The installed check and the author CLI validate the same worker replies.
use minicbor::{Decoder, Encoder};
use std::collections::BTreeMap;
use std::io;

pub type Field = (String, bool, bool);
pub type Local = (u16, u8, u8, u8, u8);

pub struct Row<'a> {
    pub author: (u32, bool),
    pub reference: [u8; 16],
    pub all_day: bool,
    pub start: i64,
    pub end: i64,
    pub local_start: Local,
    pub local_end: Local,
    pub fields: &'a [&'a str],
}

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    bytes: Vec<u8>,
    references: BTreeMap<[u8; 16], usize>,
}

impl Request {
    pub fn ask(
        mut self,
        send: impl FnOnce(Vec<u8>) -> io::Result<Vec<u8>>,
        expected: Option<&[Field]>,
    ) -> io::Result<(Vec<Field>, Vec<usize>)> {
        let raw = send(std::mem::take(&mut self.bytes))?;
        self.answer(&raw, expected)
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    fn answer(self, raw: &[u8], expected: Option<&[Field]>) -> Option<(Vec<Field>, Vec<usize>)> {
        if raw.len() > 65_536 {
            return None;
        }
        let mut d = Decoder::new(raw);
        if d.array().ok()? != Some(2) {
            return None;
        }
        let count = d.array().ok()??;
        if !(1..=8).contains(&count) {
            return None;
        }
        let mut rules: Vec<Field> = Vec::new();
        for _ in 0..count {
            if d.array().ok()? != Some(3) {
                return None;
            }
            let label = d.str().ok()?;
            if label.trim().is_empty()
                || label.len() > 128
                || label
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                || rules.iter().any(|rule| rule.0 == label)
            {
                return None;
            }
            rules.push((label.to_owned(), d.bool().ok()?, d.bool().ok()?));
        }
        if expected.is_some_and(|fields| fields != rules) {
            return None;
        }
        let mut positions = self.references;
        let n = usize::try_from(d.array().ok()??).ok()?;
        if n > positions.len() {
            return None;
        }
        let mut order = Vec::with_capacity(n);
        for _ in 0..n {
            let reference: [u8; 16] = d.bytes().ok()?.try_into().ok()?;
            order.push(positions.remove(&reference)?);
        }
        (d.position() == raw.len()).then_some((rules, order))
    }

    pub fn new(
        view: (u32, u32, u32, bool),
        month: (u16, u8),
        rows: &[Row<'_>],
    ) -> io::Result<Self> {
        if rows.len() > 255 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut e = Encoder::new(Vec::new());
        e.array(8).unwrap().str("home").unwrap();
        e.u32(view.0)
            .unwrap()
            .u32(view.1)
            .unwrap()
            .u32(view.2)
            .unwrap()
            .bool(view.3)
            .unwrap();
        e.u16(month.0).unwrap().u8(month.1).unwrap();
        e.array(rows.len().try_into().unwrap()).unwrap();
        let mut references = BTreeMap::new();
        for (i, row) in rows.iter().enumerate() {
            if references.insert(row.reference, i).is_some() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            e.array(9)
                .unwrap()
                .bytes(&row.reference)
                .unwrap()
                .bool(row.all_day)
                .unwrap();
            e.i64(row.start).unwrap().i64(row.end).unwrap();
            e.encode(row.local_start)
                .unwrap()
                .encode(row.local_end)
                .unwrap();
            e.encode(row.fields).unwrap();
            e.u32(row.author.0).unwrap().bool(row.author.1).unwrap();
        }
        Ok(Self {
            bytes: e.into_writer(),
            references,
        })
    }

    pub fn empty() -> io::Result<Self> {
        Self::new((320, 240, 1000, false), (2000, 1), &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_months_handles_and_the_installed_field_rules_are_valid() {
        let row = |id| Row {
            author: (1, false),
            reference: [id; 16],
            all_day: true,
            start: 0,
            end: 1,
            local_start: (1970, 1, 1, 0, 0),
            local_end: (1970, 1, 2, 0, 0),
            fields: &["Lunch"],
        };
        let request = |rows: &[Row<'_>]| Request::new((640, 480, 1000, false), (1970, 1), rows);
        assert!(request(&[row(1), row(1)]).is_err());
        let month = request(&[row(1), row(2)]).unwrap();
        let rules = vec![("Title".to_owned(), false, true)];
        let reply = |fields: &[Field], order: &[u8]| {
            let mut e = Encoder::new(Vec::new());
            e.array(2)
                .unwrap()
                .encode(fields)
                .unwrap()
                .array(order.len().try_into().unwrap())
                .unwrap();
            for id in order {
                e.bytes(&[*id; 16]).unwrap();
            }
            e.into_writer()
        };
        let read = |raw: &[u8]| month.clone().ask(|_| Ok(raw.to_vec()), Some(&rules)).ok();
        assert_eq!(read(&reply(&rules, &[2, 1])).unwrap().1, [1, 0]);
        assert_eq!(read(&reply(&rules, &[2])).unwrap().1, [1]);
        assert!(read(&reply(&rules, &[2, 2])).is_none());
        assert!(read(&reply(&rules, &[3])).is_none());
        assert!(read(&reply(&[("Title".into(), true, true)], &[1])).is_none());
        let mut bytes = reply(&rules, &[1]);
        bytes.push(0);
        assert!(read(&bytes).is_none());
        for fields in [
            vec![],
            vec![(" ".into(), false, false)],
            vec![rules[0].clone(); 2],
        ] {
            assert!(
                Request::empty()
                    .unwrap()
                    .answer(&reply(&fields, &[]), None)
                    .is_none()
            );
        }
    }
}
