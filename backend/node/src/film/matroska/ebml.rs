//! Read only the elements the caller asks for. No recursion, and no
//! allocation based on an element's declared length.

/// A variable-width integer and the number of bytes it occupies.
pub(super) fn vint(bytes: &[u8]) -> Option<(u64, usize)> {
    let width = bytes.first()?.leading_zeros() as usize + 1;
    let n = uint(bytes.get(..width)?)?;
    Some((n ^ (1 << (7 * width)), width))
}

pub(super) fn uint(bytes: &[u8]) -> Option<u64> {
    (1..=8)
        .contains(&bytes.len())
        .then(|| bytes.iter().fold(0, |n, &byte| (n << 8) | u64::from(byte)))
}

pub(super) struct Header {
    pub id: u64,
    pub len: usize,
    /// None for an unknown length, allowed for the Segment and Cluster.
    pub size: Option<u64>,
}

pub(super) fn header(bytes: &[u8]) -> Option<Header> {
    let width = bytes.first()?.leading_zeros() as usize + 1;
    if width > 4 {
        return None;
    }
    let id = uint(bytes.get(..width)?)?;
    let (size, n) = vint(bytes.get(width..)?)?;
    Some(Header {
        id,
        len: width + n,
        size: (size != (1 << (7 * n)) - 1).then_some(size),
    })
}

/// Consume a complete element. A short or unknown-sized child invalidates
/// its parent; do not guess where the next child starts.
pub(super) fn take<'a>(input: &mut &'a [u8]) -> Option<(u64, &'a [u8])> {
    let h = header(input)?;
    let size = usize::try_from(h.size?).ok()?;
    let (body, rest) = input.get(h.len..)?.split_at_checked(size)?;
    *input = rest;
    Some((h.id, body))
}
