//! The WGC thread owns one staging texture, replaced on a change of size.
use super::super::wgc::{Conversion, bgra};
use super::*;
use crate::Surface;

#[derive(Default)]
pub(crate) struct Pictures {
	conversion: Conversion,
	staging: Option<(Size, ID3D11Texture2D)>,
}

impl Pictures {
	pub(crate) fn capture(
		&mut self,
		device: &ID3D11Device,
		source: &ID3D11Texture2D,
		size: Size,
	) -> Result<Surface, Error> {
		self.conversion.picture(
			|| Texture::capture(device, source, size, None).map(Surface::Texture),
			|| read(&mut self.staging, device, source, size),
		)
	}
}

fn read(
	staging: &mut Option<(Size, ID3D11Texture2D)>,
	device: &ID3D11Device,
	source: &ID3D11Texture2D,
	size: Size,
) -> Result<I420, Error> {
	let mut desc = D3D11_TEXTURE2D_DESC::default();
	unsafe { source.GetDesc(&mut desc) };
	if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM || desc.Width < size.width || desc.Height < size.height
		|| desc.SampleDesc.Count != 1 || size.width < 2 || size.height < 2
	{
		return Err(Error::Codec("invalid WGC BGRA surface geometry or format".into()));
	}
	if staging.as_ref().is_none_or(|(old, _)| *old != size) {
		desc.Width = size.width;
		desc.Height = size.height;
		desc.ArraySize = 1;
		desc.MipLevels = 1;
		desc.Usage = D3D11_USAGE_STAGING;
		desc.BindFlags = 0;
		desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
		desc.MiscFlags = 0;
		let mut next = None;
		unsafe { device.CreateTexture2D(&desc, None, Some(&mut next)) }
			.map_err(|e| err("CreateTexture2D (WGC staging)", e))?;
		let next = next.ok_or_else(|| Error::Codec("no WGC staging texture".into()))?;
		*staging = Some((size, next));
	}
	let (_, staging) = staging.as_ref().unwrap();
	let region = D3D11_BOX {
		left: 0, top: 0, front: 0,
		right: size.width, bottom: size.height, back: 1,
	};
	let context = unsafe { device.GetImmediateContext() }.map_err(|e| err("GetImmediateContext", e))?;
	let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
	// Both textures are single-sample BGRA on this capture's device. The
	// visible rectangle fits both; padding outside it is never shared.
	unsafe {
		context.CopySubresourceRegion(staging, 0, 0, 0, 0, source, 0, Some(&region));
		context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
			.map_err(|e| err("Map (WGC staging)", e))?;
	}
	let _guard = UnmapGuard { context: &context, resource: staging };
	let len = (mapped.RowPitch as usize).checked_mul(size.height as usize)
		.filter(|&len| len <= isize::MAX as usize)
		.ok_or_else(|| Error::Codec("WGC staging surface too large".into()))?;
	// SAFETY: Map gives height rows of RowPitch bytes until the guard
	// unmaps them. Conversion owns its result before WGC can reuse the frame.
	let bytes = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len) };
	bgra(bytes, mapped.RowPitch, size)
}

#[cfg(feature = "lalia-test")]
pub fn check_warp() {
	use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
	use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;

	let mut device = None;
	unsafe {
		D3D11CreateDevice(
			None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
			None, D3D11_SDK_VERSION, Some(&mut device), None, None,
		)
	}.expect("create WARP");
	let device = device.unwrap();
	assert!(device.cast::<ID3D11VideoDevice>().is_err());
	let fault = discovery("device removed", windows::core::Error::from_hresult(DXGI_ERROR_DEVICE_REMOVED));
	assert!(matches!(fault, Error::Codec(_)));
	let mut pictures = Pictures::default();
	for size in [Size::new(67, 35), Size::new(67, 35), Size::new(82, 44)] {
		let pool = Size::new(88, 48);
		let pixels: Vec<_> = (0..pool.pixels()).flat_map(|i| [i as u8, (i >> 2) as u8, 73, 255]).collect();
		let texture = upload_bgra(&device, pool, &pixels);
		let frame = pictures.capture(&device, &texture, size).unwrap();
		drop(texture);
		let Surface::I420(actual) = frame else { panic!("WARP did not use readback") };
		let expected = bgra(&pixels, pool.width * 4, size).unwrap();
		assert_eq!(actual.data(), expected.data());
		assert_eq!(actual.color(), expected.color());
	}
}
