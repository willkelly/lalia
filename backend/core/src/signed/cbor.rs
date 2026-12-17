//! RFC 8949 core deterministic encoding, restricted to the history vocabulary.

use super::Error;

pub const MAX_BYTES: usize = 1 << 20;
pub(super) const MAX_ENTRIES: usize = 256;
const MAX_DEPTH: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    Unsigned(u64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Value>),
    /// Encoding sorts keys in wire order and rejects duplicates. Decoding
    /// returns that order. A flat list keeps even many small maps compact.
    Map(Vec<(String, Value)>),
    Bool(bool),
    Null,
}

pub fn encode(value: &Value) -> Result<Vec<u8>, Error> {
    let mut out = Encoder::default();
    out.value(value, 0)?;
    Ok(out.finish())
}

/// Require exactly one canonical value, including in opaque extensions.
pub fn decode(bytes: &[u8]) -> Result<Value, Error> {
    let mut input = Decoder::new(bytes)?;
    let value = input.value(0)?;
    input.finish()?;
    Ok(value)
}

// For text keys, comparing encoded heads orders by UTF-8 byte length.
fn key_order(key: &str) -> (usize, &str) {
    (key.len(), key)
}

// Additional information and number of following argument bytes.
fn argument(n: u64) -> (u8, usize) {
    match n {
        0..=23 => (n as u8, 0),
        24..=0xff => (24, 1),
        0x100..=0xffff => (25, 2),
        0x10000..=0xffffffff => (26, 4),
        _ => (27, 8),
    }
}

#[derive(Default)]
pub(super) struct Encoder(Vec<u8>);

impl Encoder {
    pub(super) fn finish(self) -> Vec<u8> {
        self.0
    }

    pub(super) fn append(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_BYTES - self.0.len() {
            return Err(Error::Limit);
        }
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    fn head(&mut self, major: u8, n: u64) -> Result<(), Error> {
        let (info, size) = argument(n);
        self.append(&[major << 5 | info])?;
        self.append(&n.to_be_bytes()[8 - size..])
    }

    pub(super) fn text(&mut self, s: &str) -> Result<(), Error> {
        self.head(3, s.len() as u64)?;
        self.append(s.as_bytes())
    }

    pub(super) fn bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.bytes_header(bytes.len())?;
        self.append(bytes)
    }

    pub(super) fn bytes_header(&mut self, len: usize) -> Result<(), Error> {
        self.head(2, len as u64)
    }

    fn collection(&mut self, major: u8, len: usize, depth: usize) -> Result<(), Error> {
        if len > MAX_ENTRIES || depth >= MAX_DEPTH {
            return Err(Error::Limit);
        }
        self.head(major, len as u64)
    }

    pub(super) fn array_header(&mut self, len: usize) -> Result<(), Error> {
        self.collection(4, len, 0)
    }

    pub(super) fn array(&mut self, values: &[Value], depth: usize) -> Result<(), Error> {
        self.collection(4, values.len(), depth)?;
        for item in values {
            self.value(item, depth + 1)?;
        }
        Ok(())
    }

    fn value(&mut self, value: &Value, depth: usize) -> Result<(), Error> {
        match value {
            Value::Unsigned(n) => self.head(0, *n),
            Value::Bytes(b) => self.bytes(b),
            Value::Text(s) => self.text(s),
            Value::Array(items) => self.array(items, depth),
            Value::Map(entries) => {
                self.collection(5, entries.len(), depth)?;
                let mut sorted: Vec<_> = entries.iter().collect();
                sorted.sort_unstable_by(|a, b| key_order(&a.0).cmp(&key_order(&b.0)));
                let mut previous = None;
                for (key, item) in sorted {
                    if previous == Some(key) {
                        return Err(Error::InvalidCbor);
                    }
                    previous = Some(key);
                    self.text(key)?;
                    self.value(item, depth + 1)?;
                }
                Ok(())
            }
            Value::Bool(false) => self.append(&[0xf4]),
            Value::Bool(true) => self.append(&[0xf5]),
            Value::Null => self.append(&[0xf6]),
        }
    }
}

pub(super) struct Decoder<'a>(&'a [u8]);

impl<'a> Decoder<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::Limit);
        }
        Ok(Self(bytes))
    }

    pub(super) fn remaining(&self) -> &'a [u8] {
        self.0
    }

    pub(super) fn finish(self) -> Result<(), Error> {
        if !self.0.is_empty() {
            return Err(Error::InvalidCbor);
        }
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (prefix, rest) = self.0.split_at_checked(n).ok_or(Error::InvalidCbor)?;
        self.0 = rest;
        Ok(prefix)
    }

    fn head(&mut self, major: u8) -> Result<u64, Error> {
        let first = self.take(1)?[0];
        if first >> 5 != major {
            return Err(Error::InvalidCbor);
        }
        let info = first & 31;
        let size = match info {
            0..=23 => return Ok(info.into()),
            24..=27 => 1 << (info - 24),
            _ => return Err(Error::InvalidCbor),
        };
        let mut bytes = [0; 8];
        bytes[8 - size..].copy_from_slice(self.take(size)?);
        let n = u64::from_be_bytes(bytes);
        if argument(n).0 != info {
            return Err(Error::InvalidCbor);
        }
        Ok(n)
    }

    fn len(&mut self, major: u8, max: usize) -> Result<usize, Error> {
        let n = usize::try_from(self.head(major)?).map_err(|_| Error::Limit)?;
        if n > max {
            return Err(Error::Limit);
        }
        Ok(n)
    }

    pub(super) fn array_len(&mut self) -> Result<usize, Error> {
        self.len(4, MAX_ENTRIES)
    }

    pub(super) fn bytes(&mut self) -> Result<&'a [u8], Error> {
        let n = self.len(2, MAX_BYTES)?;
        self.take(n)
    }

    pub(super) fn text(&mut self) -> Result<&'a str, Error> {
        let n = self.len(3, MAX_BYTES)?;
        str::from_utf8(self.take(n)?).map_err(|_| Error::InvalidCbor)
    }

    pub(super) fn value(&mut self, depth: usize) -> Result<Value, Error> {
        let first = *self.0.first().ok_or(Error::InvalidCbor)?;
        Ok(match first >> 5 {
            0 => Value::Unsigned(self.head(0)?),
            2 => Value::Bytes(self.bytes()?.to_vec()),
            3 => Value::Text(self.text()?.into()),
            4 | 5 if depth >= MAX_DEPTH => return Err(Error::Limit),
            4 => {
                let len = self.array_len()?;
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(self.value(depth + 1)?);
                }
                Value::Array(items)
            }
            5 => {
                let len = self.len(5, MAX_ENTRIES)?;
                let mut entries = Vec::with_capacity(len);
                let mut previous = None;
                for _ in 0..len {
                    let key = self.text()?;
                    if previous.is_some_and(|p| p >= key_order(key)) {
                        return Err(Error::InvalidCbor);
                    }
                    previous = Some(key_order(key));
                    entries.push((key.into(), self.value(depth + 1)?));
                }
                Value::Map(entries)
            }
            7 => match self.take(1)?[0] {
                0xf4 => Value::Bool(false),
                0xf5 => Value::Bool(true),
                0xf6 => Value::Null,
                _ => return Err(Error::InvalidCbor),
            },
            _ => return Err(Error::InvalidCbor),
        })
    }
}
