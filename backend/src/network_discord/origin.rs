//! Body-free attribution shared by cold projections. Preserve pre-epoch
//! milliseconds and compare edit times at full nanosecond precision.
use super::*;
use lalia_core::signed::Value::{self as Field, Array, Bytes, Null, Text, Unsigned};

fn signed(field: &Field) -> io::Result<i64> {
    let Bytes(bytes) = field else {
        return Err(invalid());
    };
    Ok(i64::from_be_bytes(
        bytes.as_slice().try_into().map_err(|_| invalid())?,
    ))
}

impl Origin {
    pub(super) fn field(&self) -> Field {
        Array(vec![
            self.edit.map_or(Null, |time| {
                Array(vec![
                    Bytes(time.timestamp().to_be_bytes().to_vec()),
                    Unsigned(time.timestamp_subsec_nanos().into()),
                ])
            }),
            self.author_id.map_or(Null, |id| Unsigned(id.get())),
            Bytes(self.ts.to_be_bytes().to_vec()),
            self.author_name
                .as_ref()
                .map_or(Null, |name| Text(name.to_string())),
        ])
    }

    pub(super) fn parse(field: &Field) -> io::Result<Self> {
        let Array(fields) = field else {
            return Err(invalid());
        };
        let [edit, author, ts, name] = fields.as_slice() else {
            return Err(invalid());
        };
        let edit = match edit {
            Null => None,
            Array(time) => {
                let [seconds, Unsigned(nanos)] = time.as_slice() else {
                    return Err(invalid());
                };
                if *nanos >= 1_000_000_000 {
                    return Err(invalid());
                }
                Some(
                    DateTime::from_timestamp(
                        signed(seconds)?,
                        u32::try_from(*nanos).map_err(|_| invalid())?,
                    )
                    .ok_or_else(invalid)?,
                )
            }
            _ => return Err(invalid()),
        };
        let author_id = match author {
            Null if edit.is_none() && *name == Null => None,
            Unsigned(n) => Some(NonZeroU64::new(*n).ok_or_else(invalid)?),
            _ => return Err(invalid()),
        };
        let author_name = match name {
            Null => None,
            Text(name) if name.len() <= 256 && label(name) => Some(name.as_str().into()),
            _ => return Err(invalid()),
        };
        Ok(Self {
            edit,
            author_id,
            ts: signed(ts)?,
            author_name,
        })
    }
}
