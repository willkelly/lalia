//! Local endpoints belong to the winning records. The installed check
//! and author kit use the same records, sources and form validation.
pub use super::wire::Field;
use super::wire::{self, Leaf};
use lalia_node::sync::app_reader::dated::FORMAT;
use std::collections::BTreeMap;
use std::io;

const SUPPORTED: &[u8] = &[6, 7];

pub type Local = (u16, u8, u8, u8, u8);

pub struct Row<'a> {
    pub author: (u32, bool),
    pub id: u32,
    pub data: &'a [u8],
    pub links: Vec<Option<u32>>,
    pub local_start: Local,
    pub local_end: Local,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    bytes: Vec<u8>,
    references: BTreeMap<u32, usize>,
}

impl Request {
    pub fn ask(
        self,
        send: impl FnOnce(Vec<u8>) -> io::Result<Vec<u8>>,
        expected: Option<&[Field]>,
    ) -> io::Result<(Vec<Field>, Vec<usize>)> {
        let raw = send(self.bytes)?;
        let invalid = io::ErrorKind::InvalidData;
        let rows = wire::tree(&raw, SUPPORTED)
            .and_then(wire::Tree::passive)
            .map_err(|_| invalid)?;
        let mut leaves = rows.into_iter().flatten();
        let Some(Leaf::Form(rules)) = leaves.next() else {
            return Err(invalid.into());
        };
        // Bind the editor to the rules from the empty installation question.
        if expected.is_some_and(|fields| fields != rules) {
            return Err(invalid.into());
        }
        let mut positions = self.references;
        let mut order = Vec::new();
        for leaf in leaves {
            let Leaf::Date(id) = leaf else {
                return Err(invalid.into());
            };
            order.push(positions.remove(&id).ok_or(invalid)?);
        }
        Ok((rules, order))
    }

    pub fn new(
        view: (u32, u32, u32, bool),
        month: (u16, u8),
        rows: &[Row<'_>],
    ) -> io::Result<Self> {
        if rows.len() > 255 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut e = wire::begin("home", view, SUPPORTED);
        e.array(rows.len().try_into().unwrap()).unwrap();
        let mut references = BTreeMap::new();
        for (i, row) in rows.iter().enumerate() {
            if row.id == 0
                || row.author.0 == 0
                || row.links.len() > 8
                || row.links.contains(&Some(0))
                || references.insert(row.id, i).is_some()
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // Project each winning revision as one original, preserving
            // even fields unknown to this editor.
            wire::record(
                &mut e,
                FORMAT,
                row.id,
                (0, 0),
                row.data,
                row.author,
                &row.links,
            );
        }
        wire::sources(&mut e, 0, &[], 1 + rows.len());
        e.encode((2, month.0, month.1)).unwrap();
        for row in rows {
            e.encode((3, row.id, row.local_start, row.local_end))
                .unwrap();
        }
        e.null().unwrap();
        Ok(Self {
            bytes: wire::finish(e)?,
            references,
        })
    }

    pub fn empty() -> io::Result<Self> {
        Self::new(wire::CHECK_VIEW, (2000, 1), &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicbor::{Decoder, Encoder, bytes::ByteVec};

    fn row(id: u32) -> Row<'static> {
        Row {
            author: (17, true),
            id,
            // An extra field and a trailing element unknown to the editor.
            data: b"\x85\xf5\x00\x01\x82\x65Lunch\x61X\xf6",
            links: vec![Some(42), None],
            local_start: (1970, 1, 1, 0, 0),
            local_end: (1970, 1, 2, 0, 0),
        }
    }

    fn reply(fields: &[Field], order: &[u32]) -> Vec<u8> {
        let mut e = Encoder::new(Vec::new());
        e.array(3).unwrap().array(1).unwrap();
        e.array(1 + u64::try_from(order.len().div_ceil(8)).unwrap())
            .unwrap();
        e.encode([(6, fields)]).unwrap();
        for ids in order.chunks(8) {
            e.array(ids.len().try_into().unwrap()).unwrap();
            for id in ids {
                e.encode((7, id)).unwrap();
            }
        }
        e.bytes(&[]).unwrap().null().unwrap();
        e.into_writer()
    }

    #[test]
    fn date_sources_refer_to_the_exact_winning_record() {
        let event = row(u32::MAX);
        let request = Request::new(
            (640, 480, 1000, false),
            (1970, 1),
            std::slice::from_ref(&event),
        )
        .unwrap();
        let mut d = Decoder::new(&request.bytes);
        assert_eq!(d.array().unwrap(), Some(11));
        for _ in 0..5 {
            d.skip().unwrap();
        }
        assert_eq!(d.decode::<Vec<u8>>().unwrap(), SUPPORTED);
        assert_eq!(d.array().unwrap(), Some(1));
        assert_eq!(d.array().unwrap(), Some(8));
        assert_eq!(d.u32().unwrap(), event.id);
        assert_eq!(d.u32().unwrap(), 0);
        assert_eq!(d.u32().unwrap(), 0);
        assert_eq!(d.bytes().unwrap(), event.data);
        assert_eq!(d.u32().unwrap(), 17);
        assert!(d.bool().unwrap());
        assert_eq!(d.decode::<Vec<Option<u32>>>().unwrap(), event.links);
        assert_eq!(d.u32().unwrap(), FORMAT);
        assert_eq!(d.u8().unwrap(), 0);
        assert!(d.bytes().unwrap().is_empty());
        assert_eq!(d.array().unwrap(), Some(2));
        assert_eq!(d.decode::<(u8, u16, u8)>().unwrap(), (2, 1970, 1));
        assert_eq!(
            d.decode::<(u8, u32, Local, Local)>().unwrap(),
            (3, event.id, event.local_start, event.local_end)
        );
        d.null().unwrap();
        assert_eq!(d.position(), request.bytes.len());
    }

    #[test]
    fn a_form_and_255_dates_fit_one_tree() {
        let rules = vec![("Title".to_owned(), false, true)];
        for n in [254, 255, 256] {
            let rows: Vec<_> = (1..=n).map(row).collect();
            let order: Vec<_> = (1..=n).rev().collect();
            let request = Request::new(wire::CHECK_VIEW, (1970, 1), &rows);
            let raw = reply(&rules, &order);
            if n > 255 {
                assert_eq!(request.err().unwrap().kind(), io::ErrorKind::InvalidInput);
                assert_eq!(wire::tree(&raw, SUPPORTED), Err(wire::Error::TooMuch));
            } else {
                let (_, selected) = request.unwrap().ask(|_| Ok(raw), Some(&rules)).unwrap();
                assert!(selected.into_iter().eq((0..rows.len()).rev()));
            }
        }
    }

    #[test]
    fn date_links_and_form_fields_are_bounded() {
        let empty = Request::empty().unwrap();
        let accepts =
            |fields: &[Field]| empty.clone().ask(|_| Ok(reply(fields, &[])), None).is_ok();
        for n in [7, 8, 9] {
            let mut event = row(1);
            event.links = (2..=n + 1).map(Some).collect();
            let request = Request::new(wire::CHECK_VIEW, (1970, 1), &[event]);
            assert_eq!(request.is_ok(), n <= 8, "links {n}");
            let fields: Vec<_> = (1..=n).map(|i| (i.to_string(), false, true)).collect();
            assert_eq!(accepts(&fields), n <= 8, "fields {n}");
        }
        for n in [127, 128, 129] {
            let name = format!("{}é", "x".repeat(n - 2));
            assert_eq!(accepts(&[(name, false, true)]), n <= 128, "field label {n}");
        }
    }

    #[test]
    fn the_form_must_come_first_and_appear_only_once() {
        fn accepted(column: impl minicbor::Encode<()>) -> bool {
            let request = Request::new((640, 480, 1000, false), (1970, 1), &[row(1)]).unwrap();
            let raw = minicbor::to_vec(([column], ByteVec::from(vec![]), None::<()>)).unwrap();
            request.ask(|_| Ok(raw), None).is_ok()
        }
        let form = [(6, [("Title", false, true)])];
        let date = [(7, 1)];
        assert!(accepted((form, date)));
        assert!(!accepted([date]));
        assert!(!accepted((date, form)));
        assert!(!accepted([form, form]));
    }

    #[test]
    fn only_this_months_handles_and_the_installed_field_rules_are_valid() {
        let request = |rows: &[Row<'_>]| Request::new((640, 480, 1000, false), (1970, 1), rows);
        assert!(request(&[row(0)]).is_err());
        assert!(request(&[row(1), row(1)]).is_err());
        let month = request(&[row(1), row(2)]).unwrap();
        let rules = vec![("Title".to_owned(), false, true)];
        let read = |raw: &[u8]| month.clone().ask(|_| Ok(raw.to_vec()), Some(&rules)).ok();
        assert_eq!(read(&reply(&rules, &[2, 1])).unwrap().1, [1, 0]);
        assert_eq!(read(&reply(&rules, &[2])).unwrap().1, [1]);
        assert!(read(&reply(&rules, &[2, 2])).is_none());
        assert!(read(&reply(&rules, &[3])).is_none());
        assert!(read(&reply(&[("Title".into(), true, true)], &[1])).is_none());
        assert!(read(&reply(&[("Title".into(), false, false)], &[1])).is_none());
        assert!(read(&reply(&[("Name".into(), false, true)], &[1])).is_none());
        let mut bytes = reply(&rules, &[1]);
        bytes.push(0);
        assert!(read(&bytes).is_none());
        for fields in [
            vec![],
            vec![(" ".into(), false, false)],
            vec![("a\u{2028}b".into(), false, true)],
            vec![rules[0].clone(); 2],
        ] {
            assert!(
                Request::empty()
                    .unwrap()
                    .ask(|_| Ok(reply(&fields, &[])), None)
                    .is_err()
            );
        }
    }
}
