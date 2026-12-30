//! The host owns local time conversion, native editors and all signing.
//! A drawing supplies a stable field schema and orders the current month.
use super::{array, question, rest};
use minicbor::{Decoder, Encoder, decode::Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub label: &'static str,
    pub multiline: bool,
    pub required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Local {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

pub struct Event<'a> {
    pub author: u32,
    pub mine: bool,
    pub all_day: bool,
    /// Days since 1970-01-01 for all-day events, otherwise Unix milliseconds.
    pub start: i64,
    pub end: i64,
    pub local_start: Local,
    pub local_end: Local,
    pub fields: Vec<&'a str>,
}

pub struct Month<'a> {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub dark: bool,
    pub year: u16,
    pub month: u8,
    pub events: Vec<Event<'a>>,
}

fn local(d: &mut Decoder<'_>) -> Result<Local, Error> {
    let n = array(d, 5)?;
    let time = Local {
        year: d.u16()?,
        month: d.u8()?,
        day: d.u8()?,
        hour: d.u8()?,
        minute: d.u8()?,
    };
    rest(d, n - 5)?;
    Ok(time)
}

pub fn draw(
    data: &[u8],
    rules: &[Field],
    arrange: impl FnOnce(&Month<'_>) -> Vec<usize>,
) -> Vec<u8> {
    assert!((1..=8).contains(&rules.len()));
    question(data, |d| {
        let n = array(d, 8)?;
        if d.str()? != "home" {
            return Err(Error::message("unknown pane"));
        }
        let mut page = Month {
            width: d.u32()?,
            height: d.u32()?,
            scale: d.u32()?,
            dark: d.bool()?,
            year: d.u16()?,
            month: d.u8()?,
            events: vec![],
        };
        let count = array(d, 0)?;
        if count > 255 {
            return Err(Error::message("too many dated entries"));
        }
        let mut references = Vec::new();
        for _ in 0..count {
            let size = array(d, 9)?;
            let reference = d.bytes()?;
            if reference.len() != 16 {
                return Err(Error::message("invalid dated reference"));
            }
            references.push(reference);
            let mut event = Event {
                author: 0,
                mine: false,
                all_day: d.bool()?,
                start: d.i64()?,
                end: d.i64()?,
                local_start: local(d)?,
                local_end: local(d)?,
                fields: vec![""; rules.len()],
            };
            let fields = array(d, 0)?;
            for text in event
                .fields
                .iter_mut()
                .take(usize::try_from(fields).unwrap())
            {
                *text = d.str()?;
            }
            rest(
                d,
                fields.saturating_sub(u64::try_from(rules.len()).unwrap()),
            )?;
            event.author = d.u32()?;
            event.mine = d.bool()?;
            rest(d, size - 9)?;
            page.events.push(event);
        }
        rest(d, n - 8)?;
        let order = arrange(&page);
        let mut e = Encoder::new(Vec::new());
        e.array(2)
            .unwrap()
            .array(rules.len().try_into().unwrap())
            .unwrap();
        for field in rules {
            e.array(3)
                .unwrap()
                .str(field.label)
                .unwrap()
                .bool(field.multiline)
                .unwrap()
                .bool(field.required)
                .unwrap();
        }
        let mut seen = [false; 255];
        e.array(order.len().try_into().unwrap()).unwrap();
        for i in order {
            assert!(!seen[i], "repeated event");
            seen[i] = true;
            e.bytes(references[i]).unwrap();
        }
        Ok(e.into_writer())
    })
}
