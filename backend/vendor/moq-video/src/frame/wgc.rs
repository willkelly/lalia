//! Conversion of a picked WGC picture. The first frame chooses for the whole share.
use crate::{Color, Error, I420, Size, Surface};

#[derive(Default)]
pub(super) enum Conversion {
	#[default]
	First,
	Gpu,
	Cpu,
}

impl Conversion {
	pub(super) fn picture(
		&mut self,
		gpu: impl FnOnce() -> Result<Surface, Error>,
		cpu: impl FnOnce() -> Result<I420, Error>,
	) -> Result<Surface, Error> {
		match self {
			Self::Gpu => return gpu(),
			Self::Cpu => {}
			Self::First => match gpu() {
				Ok(surface) => {
					*self = Self::Gpu;
					eprintln!("wgc gpu");
					return Ok(surface);
				}
				Err(Error::Unsupported(reason)) => {
					*self = Self::Cpu;
					eprintln!("wgc error {reason}");
					eprintln!("wgc cpu");
				}
				Err(error) => return Err(error),
			},
		}
		cpu().map(Surface::I420)
	}
}

// WGC gives the visible size separately from the texture allocation. As in
// PipeWire, leave out the odd right and bottom edges before choosing the matrix.
pub(super) fn bgra(bytes: &[u8], pitch: u32, visible: Size) -> Result<I420, Error> {
	let size = Size::new(visible.width & !1, visible.height & !1);
	I420::from_bgra(bytes, pitch, size, Color::infer(size))
}

#[cfg(feature = "lalia-test")]
pub fn check_conversion() {
	let visible = Size::new(67, 35);
	let size = Size::new(66, 34);
	let pitch = 320;
	let mut bytes = vec![0xa5; pitch * 40];
	let mut packed = Vec::new();
	for y in 0..34 {
		for x in 0..66 {
			let pixel = [(3 * x) as u8, (7 * y) as u8, (x ^ y) as u8, 255];
			let at = y * pitch + 4 * x;
			bytes[at..at + 4].copy_from_slice(&pixel);
			packed.extend_from_slice(&pixel);
		}
	}
	let expected = I420::from_bgra(&packed, 4 * size.width, size, Color::infer(size)).unwrap();
	let read = || bgra(&bytes, pitch as u32, visible);
	let mut path = Conversion::First;
	for _ in 0..2 {
		let surface = path.picture(|| Err(Error::Unsupported("no video processor".into())), read).unwrap();
		let Surface::I420(actual) = surface else { panic!("expected CPU picture") };
		assert_eq!(actual.data(), expected.data());
		assert_eq!(actual.color(), expected.color());
		assert_eq!((actual.width(), actual.height()), (66, 34));
	}
	assert!(path.picture(|| panic!("discovered twice"), read).is_ok());
	assert!(bgra(&bytes, 260, visible).is_err());
	assert!(bgra(&bytes[..pitch * 34 - 1], pitch as u32, visible).is_err());

	let mut first = Conversion::First;
	let transient = || Err(Error::Codec("transient".into()));
	let failed = first.picture(transient, || panic!("transient fault switched to CPU"));
	assert!(matches!(failed, Err(Error::Codec(_))));
	assert!(first.picture(|| read().map(Surface::I420), || unreachable!()).is_ok());
	let later = first.picture(|| Err(Error::Unsupported("after resize".into())), || unreachable!());
	assert!(matches!(later, Err(Error::Unsupported(_))));
}
