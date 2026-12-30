//! Framing shared by the desktop and worker. See extension-drawing-wire.md.
use std::io::{self, Read};
use std::ops::RangeInclusive;

/// Only request lengths carry a flag. Component and reply lengths are plain.
pub const REDUCING: u32 = 1 << 30;
pub const COMPONENT: usize = 1 << 20;
pub const REQUEST: usize = 512 << 10;
pub const REPLY: usize = 64 << 10;

pub fn frame(
    input: &mut impl Read,
    length: u32,
    sizes: RangeInclusive<usize>,
) -> io::Result<Vec<u8>> {
    let n = usize::try_from(length).unwrap();
    if !sizes.contains(&n) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; n];
    input.read_exact(&mut data)?;
    Ok(data)
}

#[test]
fn reject_invalid_lengths_before_reading_the_payload() {
    for limit in [COMPONENT, REQUEST, REPLY] {
        let mut input = &[7, 8][..];
        for bad in [0, u32::try_from(limit + 1).unwrap()] {
            let result = frame(&mut input, bad, 1..=limit);
            assert!(
                result.is_err_and(|e| e.kind() == io::ErrorKind::InvalidData),
                "length check"
            );
            assert_eq!(input, [7, 8]);
        }
        assert_eq!(frame(&mut input, 1, 1..=limit).unwrap(), [7]);
        let short = frame(&mut input, 2, 1..=limit);
        assert_eq!(short.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
