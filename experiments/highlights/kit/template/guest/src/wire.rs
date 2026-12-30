use super::*;
use minicbor::{Decoder, Encoder, bytes::ByteSlice, data::Type, decode::Error};
use std::collections::{BTreeMap, BTreeSet};

fn question<'a, T>(data: &'a [u8], read: impl FnOnce(&mut Decoder<'a>) -> Result<T, Error>) -> T {
    assert!((1..=524_288).contains(&data.len()));
    let mut d = Decoder::new(data);
    let value = read(&mut d).expect("bad extension request");
    assert_eq!(d.position(), data.len());
    value
}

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

// The signed body includes the pair, byte string header, link array and
// 120 bytes per exact reference. Handles only exist during drawing.
fn data_limit(links: usize) -> usize {
    assert!(links <= 8);
    let room = 1024 - 2 - 120 * links;
    room - if room > 257 { 3 } else { 2 }
}

fn change<'a>(d: &mut Decoder<'a>, kind: u32) -> Result<Change<'a>, Error> {
    let data = d.bytes()?;
    assert!(data.len() <= data_limit(0));
    Ok(Change {
        kind,
        data,
        author: d.u32()?,
        mine: d.bool()?,
    })
}

pub fn reduce(data: &[u8], choose: impl FnOnce(u32, &[Change<'_>]) -> Reduction) -> Vec<u8> {
    let (format, changes) = question(data, |d| {
        let fields = array(d, 2)?;
        let format = d.u32()?;
        let n = array(d, 1)?;
        assert!(format != 0 && n <= 255);
        let mut changes = Vec::new();
        for _ in 0..n {
            let size = array(d, 4)?;
            let kind = d.u32()?;
            changes.push(change(d, kind)?);
            rest(d, size - 4)?;
        }
        rest(d, fields - 2)?;
        Ok((format, changes))
    });
    let Reduction { keep, free } = choose(format, &changes);
    let mut e = Encoder::new(Vec::new());
    e.array(2)
        .unwrap()
        .array(keep.len().try_into().unwrap())
        .unwrap();
    let mut retained = [false; 255];
    for (at, &(index, show, key)) in keep.iter().enumerate() {
        assert!(index < changes.len());
        assert!(if at == 0 {
            index == 0
        } else {
            index > keep[at - 1].0
        });
        assert!(!show || keep[0].1);
        retained[index] = true;
        match key {
            None => e.encode((index, show)),
            Some(Key::Sort(k)) => e.encode((index, show, k)),
            Some(Key::Interval(from, to)) => {
                assert!(from < to);
                e.encode((index, show, (from, to)))
            }
        }
        .unwrap();
    }
    assert!(free.windows(2).all(|w| w[0] < w[1]));
    for &i in &free {
        assert!(i < changes.len());
        assert!(if i == 0 {
            retained[0] && !keep[0].1
        } else {
            !retained[i]
        });
    }
    e.encode(free).unwrap();
    e.into_writer()
}

fn local(d: &mut Decoder<'_>) -> Result<Local, Error> {
    let size = array(d, 5)?;
    let time = Local {
        year: d.u16()?,
        month: d.u8()?,
        day: d.u8()?,
        hour: d.u8()?,
        minute: d.u8()?,
    };
    rest(d, size - 5)?;
    let y = time.year;
    let days = match time.month {
        2 if y.is_multiple_of(400) || y.is_multiple_of(4) && !y.is_multiple_of(100) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    assert!((1..=9999).contains(&y) && (1..=days).contains(&time.day));
    assert!(time.hour < 24 && time.minute < 60);
    Ok(time)
}

fn extra<'a, T: minicbor::Decode<'a, ()>>(d: &mut Decoder<'a>, n: u64) -> Result<Access<T>, Error> {
    if n == 0 {
        return Ok(Access::Withheld);
    }
    let value = d.decode::<Option<T>>()?;
    rest(d, n - 1)?;
    Ok(value.map_or(Access::Unknown, Access::Known))
}

impl<C> minicbor::Encode<C> for Selection {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match *self {
            Self::All => e.null(),
            Self::Kind(kind) => e.u32(kind),
            Self::Linked(id) => e.encode([id]),
        }?;
        Ok(())
    }
}

fn selection(d: &mut Decoder<'_>, entries: &[Entry<'_>]) -> Result<Selection, Error> {
    assert!(entries.len() <= 255);
    let selected = match d.datatype()? {
        Type::Null => {
            d.null()?;
            Selection::All
        }
        Type::Array => {
            assert_eq!(array(d, 1)?, 1);
            let id = d.u32()?;
            assert!(entries.first().is_some_and(|e| e.id == id && e.target == 0));
            Selection::Linked(id)
        }
        _ => Selection::Kind(d.u32()?),
    };
    let mut groups = 0;
    let mut original = 0;
    let mut bytes = 0;
    for entry in entries {
        bytes += entry.change.data.len();
        if entry.target == 0 {
            groups += 1;
            original = entry.id;
        } else {
            assert_eq!(entry.target, original);
        }
    }
    let pinned = usize::from(matches!(selected, Selection::Linked(_)));
    assert!(groups <= 48 + pinned);
    // Always admit the first whole group after the optional pin.
    assert!(bytes <= 16 * 1024 || groups <= 1 + pinned);
    Ok(selected)
}

fn sources<'a>(
    d: &mut Decoder<'a>,
    view: &mut View<'a>,
    ids: &BTreeMap<u32, usize>,
) -> Result<(), Error> {
    let mut dates = 0;
    let count = array(d, 0)?;
    if count == 0 {
        assert!(view.entries.is_empty() && view.state.is_empty());
    }
    for _ in 0..count {
        let size = array(d, 2)?;
        match d.u8()? {
            tag @ (0 | 1) => {
                assert!(size >= 3 && view.directory.len() < 64);
                let reference = d
                    .bytes()?
                    .try_into()
                    .map_err(|_| Error::message("bad reference"))?;
                let name = d.str()?;
                let source = if tag == 0 {
                    Source::Person {
                        online: extra(d, size - 3)?,
                    }
                } else {
                    assert!(size >= 4);
                    Source::Channel {
                        archived: d.bool()?,
                        unread: extra(d, size - 4)?,
                    }
                };
                view.directory.push(Destination {
                    name,
                    source,
                    reference,
                });
            }
            2 => {
                assert!(size >= 3);
                let (year, month) = (d.u16()?, d.u8()?);
                assert!((1..=9999).contains(&year) && (1..=12).contains(&month));
                assert!(view.month.replace((year, month)).is_none());
                rest(d, size - 3)?;
            }
            3 => {
                dates += 1;
                assert!(size >= 4 && dates <= 255 && view.month.is_some());
                let entry = &mut view.entries[ids[&d.u32()?]];
                assert!(entry.local.is_none());
                entry.local = Some((local(d)?, local(d)?));
                rest(d, size - 4)?;
            }
            4 => {
                assert_eq!(count, 1);
                view.selection = Some(selection(d, &view.entries)?);
                rest(d, size - 2)?;
            }
            _ => return Err(Error::message("unknown source")),
        }
    }
    Ok(())
}

fn view<'a>(d: &mut Decoder<'a>, ids: &mut BTreeMap<u32, usize>) -> Result<View<'a>, Error> {
    let fields = array(d, 11)?;
    let mut view = View {
        name: d.str()?,
        width: d.u32()?,
        height: d.u32()?,
        scale: d.u32()?,
        dark: d.bool()?,
        ..View::default()
    };
    for _ in 0..array(d, 0)? {
        let tag = d.u8()?;
        assert!(view.supported.last().is_none_or(|&last| last < tag));
        view.supported.push(tag);
    }
    for _ in 0..array(d, 0)? {
        let size = array(d, 8)?;
        let (id, kind, target) = (d.u32()?, d.u32()?, d.u32()?);
        assert!(target == 0 || ids.contains_key(&target));
        assert!(id != 0 && ids.insert(id, view.entries.len()).is_none());
        let change = change(d, kind)?;
        let count = array(d, 0)?;
        assert!(count <= 8);
        let mut links = Vec::new();
        for _ in 0..count {
            let link = d.decode::<Option<u32>>()?;
            assert_ne!(link, Some(0));
            links.push(link);
        }
        assert!(change.data.len() <= data_limit(links.len()));
        let format = d.u32()?;
        assert_ne!(format, 0);
        view.entries.push(Entry {
            id,
            target,
            format,
            change,
            links,
            local: None,
        });
        rest(d, size - 8)?;
    }
    let place = d.u8()?;
    view.state = d.bytes()?;
    assert!(view.state.len() <= 4096);
    if place == 0 {
        sources(d, &mut view, ids)?;
    } else {
        assert!(view.name.is_empty() && view.entries.is_empty() && view.state.is_empty());
        assert_eq!(
            (view.width, view.height, view.scale, view.dark),
            (0, 0, 0, false)
        );
        assert_eq!(array(d, 0)?, 0);
    }
    view.place = match place {
        0 => {
            d.null()?;
            Place::Pane
        }
        1 => {
            let (text, names_me, answers_me) = d.decode()?;
            Place::Beside {
                text,
                names_me,
                answers_me,
            }
        }
        2 => {
            let (argument, random): (&str, Option<&ByteSlice>) = d.decode()?;
            let random: Option<&[u8]> = random.map(AsRef::as_ref);
            assert!(argument.len() <= 1024 && random.is_none_or(|r| (1..=1024).contains(&r.len())));
            Place::Answer { argument, random }
        }
        _ => return Err(Error::message("unknown place")),
    };
    rest(d, fields - 11)?;
    Ok(view)
}

pub fn draw(data: &[u8], paint: impl FnOnce(&View<'_>) -> Drawing) -> Vec<u8> {
    let mut ids = BTreeMap::new();
    let view = question(data, |d| view(d, &mut ids));
    let answer = paint(&view);
    assert!(answer.state.len() <= 4096 && (view.place == Place::Pane || answer.state.is_empty()));
    let columns = answer.columns;
    // Preserve the host's Full result without exposing a prefix of the drawing.
    let full = || {
        [
            vec![0x83, 0x81, 0x98, 65],
            [0x81, 0x82, 0, 0x60].repeat(65),
            vec![0x40, 0xf6],
        ]
        .concat()
    };
    if columns.len() > 8
        || columns.iter().map(Vec::len).sum::<usize>() > 64
        || columns.iter().flatten().map(Vec::len).sum::<usize>() > 256
    {
        return full();
    }
    let mut e = Encoder::new(Vec::new());
    let mut keys = BTreeSet::new();
    e.array(3)
        .unwrap()
        .array(columns.len().try_into().unwrap())
        .unwrap();
    for column in &columns {
        assert!(!column.is_empty());
        e.array(column.len().try_into().unwrap()).unwrap();
        for row in column {
            assert!((1..=8).contains(&row.len()));
            e.array(row.len().try_into().unwrap()).unwrap();
            for leaf in row {
                if !encode(&mut e, leaf, &view, &ids, &mut keys) {
                    return full();
                }
            }
        }
    }
    e.bytes(&answer.state).unwrap();
    match answer.effect {
        None => e.null(),
        Some(Effect::Random(size, maximum)) => {
            assert!(matches!(view.place, Place::Answer { random: None, .. }) && columns.is_empty());
            assert!((1..=1024).contains(&size) && (1..=1031).contains(&maximum));
            e.encode((1, size, maximum))
        }
        Some(Effect::Initial(selected)) => {
            assert!(view.place == Place::Pane && view.selection.is_none());
            assert!(view.directory.is_empty() && view.month.is_none());
            assert!(columns.is_empty() && answer.state.is_empty());
            assert!(!matches!(selected, Selection::Linked(_)));
            e.encode((2, selected))
        }
    }
    .unwrap();
    let bytes = e.into_writer();
    if bytes.len() > 65536 { full() } else { bytes }
}

fn bytes(data: &[u8]) -> &ByteSlice {
    data.into()
}

fn encode(
    e: &mut Encoder<Vec<u8>>,
    leaf: &Leaf,
    view: &View<'_>,
    ids: &BTreeMap<u32, usize>,
    keys: &mut BTreeSet<u32>,
) -> bool {
    let tag = |n| {
        assert!(view.supported.contains(&n), "unsupported leaf");
        n
    };
    match leaf {
        Leaf::Text(text) => {
            if text.len() > 1024 {
                return false;
            }
            e.encode((tag(0), text))
        }
        Leaf::Button(c, ..) | Leaf::Checkbox(c, _) | Leaf::Field(c, _) => {
            assert!(c.key != 0 && keys.insert(c.key) && !c.label.is_empty());
            assert!(c.target == 0 || view.entries[ids[&c.target]].target == 0);
            if c.label.len() > 1024 {
                return false;
            }
            let Control {
                key,
                label,
                enabled,
                kind,
                target,
            } = c;
            match leaf {
                Leaf::Checkbox(_, checked) => {
                    e.encode((tag(2), key, label, enabled, kind, target, checked))
                }
                Leaf::Button(_, _, links) | Leaf::Field(_, links) => {
                    let limit = data_limit(links.len());
                    for id in links {
                        assert!(id != target && view.entries[ids[id]].target == 0);
                    }
                    if let Leaf::Button(_, data, _) = leaf {
                        assert!(data.len() <= limit);
                        e.encode((
                            tag(1),
                            key,
                            label,
                            enabled,
                            kind,
                            target,
                            bytes(data),
                            links,
                        ))
                    } else {
                        e.encode((tag(3), key, label, enabled, kind, target, links))
                    }
                }
                _ => unreachable!(),
            }
        }
        Leaf::Mark => e.encode([tag(4)]),
        Leaf::Destination(source, reference) => e.encode((tag(5), source, bytes(reference))),
        Leaf::Form(fields) => {
            assert!((1..=8).contains(&fields.len()));
            let rules: Vec<_> = fields
                .iter()
                .map(|f| (f.label, f.multiline, f.required))
                .collect();
            e.encode((tag(6), rules))
        }
        Leaf::Date(id) => {
            assert!(view.entries[ids[id]].local.is_some());
            e.encode((tag(7), id))
        }
        Leaf::Author(id) | Leaf::Time(id) => {
            assert!(ids.contains_key(id));
            let role = if matches!(leaf, Leaf::Author(_)) {
                8
            } else {
                9
            };
            e.encode((tag(role), id))
        }
        Leaf::Cell(symbol, tone, spoken) => {
            assert!(*tone <= 3 && !symbol.is_empty() && !spoken.trim().is_empty());
            if symbol.len() > 1024 || spoken.len() > 1024 {
                return false;
            }
            e.encode((tag(10), symbol, tone, spoken))
        }
        Leaf::Page(key, label, enabled, state, selected) => {
            assert!(*key != 0 && keys.insert(*key) && !label.is_empty() && state.len() <= 4096);
            if let Selection::Linked(id) = selected {
                assert_eq!(view.entries[ids[id]].target, 0);
            }
            if label.len() > 1024 {
                return false;
            }
            e.encode((tag(11), key, label, enabled, bytes(state), selected))
        }
    }
    .unwrap();
    true
}
