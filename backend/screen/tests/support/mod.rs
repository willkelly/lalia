//! Pictures that can be told apart after they were encoded.

/// Large areas of colour that depend on the time, so that a picture can be
/// told from the one before after a lossy round trip.
fn shade(x: usize, y: usize, width: usize, height: usize, n: usize) -> [u8; 3] {
    let cell = (x * 4 / width) + (y * 4 / height) * 4;
    let level = |k: usize| u8::try_from(40 + (cell * 37 + n * 23 + k * 71) % 176).unwrap();
    [level(0), level(1), level(2)]
}

pub fn paint(width: usize, height: usize, n: usize) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            rgba.extend(shade(x, y, width, height, n));
            rgba.push(255);
        }
    }
    rgba
}

/// The middle of each area, away from its edges.
pub fn looks_like(rgba: &[u8], width: usize, height: usize, n: usize) -> bool {
    (0..16).all(|cell| {
        let (x, y) = (
            (cell % 4 * 2 + 1) * width / 8,
            (cell / 4 * 2 + 1) * height / 8,
        );
        let at = (y * width + x) * 4;
        let want = shade(x, y, width, height, n);
        (0..3).all(|k| rgba[at + k].abs_diff(want[k]) < 24)
    })
}
